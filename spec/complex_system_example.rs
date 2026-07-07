//! 示例：一个参数尽可能复杂但语义自洽的 Bevy 0.18 system。
//!
//! 场景：AOE 弹幕爆炸结算——查找爆炸范围内的战斗单位，按距离衰减算伤害，
//! 施加击退、发送消息、更新统计、监听无敌消失。

use bevy_ecs::message::Message;
use bevy_ecs::prelude::*;
use bevy_ecs::system::SystemParam;
use smallvec::SmallVec;

// ============================================================
// 常量
// ============================================================

const DEFAULT_DIFFICULTY_MULTIPLIER: f32 = 1.0;
const MIN_DAMAGE_FALLOFF: f32 = 0.1;
const NEARBY_CAPACITY: usize = 32;
const PENDING_CAPACITY: usize = 16;
const KNOCKBACK_FORCE: f32 = 5.0;

// ============================================================
// 组件
// ============================================================

#[derive(Component)]
struct Health {
    current: f32,
    max: f32,
}

#[derive(Component)]
struct Position(f32, f32);

#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum Faction {
    Player,
    Enemy,
    Neutral,
}

#[derive(Component)]
struct Dead;

#[derive(Component)]
struct Invulnerable;

/// 标记"已结算"，用于把弹幕从待处理队列中摘掉。
#[derive(Component)]
struct Resolved;

#[derive(Component)]
struct AoeProjectile {
    source: Entity,
    radius: f32,
    base_damage: f32,
    faction: Faction,
    exploded: bool,
}

#[derive(Component, Clone, Copy)]
enum StatusKind {
    Burning,
    Frozen,
    Stunned,
}

#[derive(Component, Deref, DerefMut)]
struct StatusEffects(SmallVec<[StatusKind; 4]>);

#[derive(Component)]
struct Knockback {
    dx: f32,
    dy: f32,
    force: f32,
}

// ============================================================
// 资源
// ============================================================

#[derive(Resource)]
struct CombatConfig {
    damage_falloff: f32,
    max_targets_per_aoe: usize,
    friendly_fire: bool,
}

#[derive(Resource, Default)]
struct CombatStatistics {
    total_damage_dealt: f32,
    total_kills: u32,
}

#[derive(Resource)]
struct DifficultyModifier {
    damage_multiplier: f32,
}

// ============================================================
// 消息（0.18: Event → Message）
// ============================================================

#[derive(Message)]
struct DamageEvent {
    target: Entity,
    amount: f32,
    source: Entity,
    is_critical: bool,
}

#[derive(Message)]
struct DeathEvent {
    entity: Entity,
    killer: Entity,
}

#[derive(Message)]
struct AoeImpactEvent {
    center: (f32, f32),
    radius: f32,
    hit_count: usize,
}

// ============================================================
// 本地缓存
// ============================================================

#[derive(Default)]
struct SpatialCache {
    nearby: SmallVec<[Entity; NEARBY_CAPACITY]>,
    impact_count: usize,
}

// ============================================================
// 自定义 SystemParam
// ============================================================

/// 封装"存活战斗单位"的核心查询。
/// 多个系统都需要同一组字段，抽出来避免重复。
#[derive(SystemParam)]
struct AliveCombatants<'w, 's> {
    query: Query<
        'w,
        's,
        (
            &'static mut Health,
            &'static Position,
            &'static Faction,
            Option<&'static StatusEffects>,
            Entity,
        ),
        (
            Without<Dead>,
            Without<Invulnerable>,
            Or<(With<Health>, With<Faction>)>,
        ),
    >,
}

// ============================================================
// 系统
// ============================================================

/// AOE 爆炸结算。
///
/// 遍历所有已爆炸但未结算的弹幕，对范围内的存活单位造成衰减伤害，
/// 施加击退，写入伤害/死亡/影响消息，并更新战斗统计。
#[allow(clippy::too_many_arguments)]
fn resolve_aoe_explosions(
    // ── ParamSet: 两个查询可能访问同一实体的 Health ──
    //
    // 弹幕实体本身也可能有 Health（可摧毁的投射物），所以
    // p0 读弹幕、p1 写目标血量时，两者可能指向同一实体。
    // ParamSet 通过运行时互斥借用保证安全。
    mut queries: ParamSet<(
        // p0: 所有已爆炸、尚未结算的 AOE 弹幕
        Query<
            (&'static mut AoeProjectile, &'static Position, Entity),
            (Without<Dead>, Without<Resolved>),
        >,
        // p1: 所有存活战斗单位 — 5 字段 QueryData + 3 条件 QueryFilter
        Query<
            (
                &'static mut Health,
                &'static Position,
                &'static Faction,
                Option<&'static StatusEffects>,
                Entity,
            ),
            (
                Without<Dead>,
                Without<Invulnerable>,
                Or<(With<Health>, With<Faction>)>,
            ),
        >,
    )>,

    // ── 消息写入：3 个 MessageWriter ──
    mut damage_events: MessageWriter<'_, DamageEvent>,
    mut death_events: MessageWriter<'_, DeathEvent>,
    mut aoe_impact_events: MessageWriter<'_, AoeImpactEvent>,

    // ── 资源：只读配置 + 可变统计 + 可选难度修正 ──
    config: Res<'_, CombatConfig>,
    mut stats: ResMut<'_, CombatStatistics>,
    difficulty: Option<Res<'_, DifficultyModifier>>,

    // ── 本地状态：帧间复用的空间查询缓存 ──
    mut spatial_cache: Local<'_, SpatialCache>,

    // ── 命令：施加击退、标记已结算 ──
    commands: Commands<'_, '_>,

    // ── 生命周期：监听无敌效果被移除的单位 ──
    removed_invulnerable: RemovedComponents<'_, '_, Invulnerable>,

    // ── 调试：系统自身名字 ──
    system_name: SystemName,
) {
    let damage_mult = difficulty
        .map(|d| d.damage_multiplier)
        .unwrap_or(DEFAULT_DIFFICULTY_MULTIPLIER);

    // 先收集待处理的爆炸信息，避免 ParamSet 交叉借用
    let mut pending: SmallVec<
        [(Entity, (f32, f32), f32, f32, Faction); PENDING_CAPACITY],
    > = SmallVec::new();

    for (mut projectile, pos, entity) in queries.p0().iter_mut() {
        if !projectile.exploded {
            continue;
        }
        pending.push((
            entity,
            (pos.0, pos.1),
            projectile.radius,
            projectile.base_damage,
            projectile.faction,
        ));
        // 标记已结算
        commands.entity(entity).insert(Resolved);
    }

    // 逐个爆炸结算
    for (proj_entity, (cx, cy), radius, base_damage, faction) in pending {
        spatial_cache.nearby.clear();
        spatial_cache.impact_count = 0;
        let radius_sq = radius * radius;

        // ── 切换到目标查询 ──
        for (mut health, pos, target_faction, statuses, target_entity) in queries.p1().iter_mut() {
            let dx = pos.0 - cx;
            let dy = pos.1 - cy;
            let dist_sq = dx * dx + dy * dy;

            if dist_sq > radius_sq {
                continue;
            }

            // 友军伤害检查
            if !config.friendly_fire && *target_faction == faction {
                continue;
            }

            // 距离衰减
            let dist = dist_sq.sqrt();
            let falloff = (1.0 - dist / radius).max(MIN_DAMAGE_FALLOFF);
            let raw_damage = base_damage * falloff;
            let is_critical = statuses
                .map(|s| s.contains(&StatusKind::Burning))
                .unwrap_or(false);
            let final_damage = raw_damage
                * damage_mult
                * if is_critical { 1.5 } else { 1.0 };

            // 扣血
            health.current -= final_damage;
            stats.total_damage_dealt += final_damage;

            // 击退方向
            let knockback_dir = if dist > 0.0 {
                (dx / dist, dy / dist)
            } else {
                (1.0, 0.0) // 正中心，默认往右推
            };
            commands.entity(target_entity).insert(Knockback {
                dx: knockback_dir.0,
                dy: knockback_dir.1,
                force: KNOCKBACK_FORCE,
            });

            // 消息
            damage_events.write(DamageEvent {
                target: target_entity,
                amount: final_damage,
                source: proj_entity,
                is_critical,
            });

            spatial_cache.nearby.push(target_entity);
            spatial_cache.impact_count += 1;

            // 死亡判定
            if health.current <= 0.0 {
                commands.entity(target_entity).insert(Dead);
                death_events.write(DeathEvent {
                    entity: target_entity,
                    killer: proj_entity,
                });
                stats.total_kills += 1;
            }

            if spatial_cache.impact_count >= config.max_targets_per_aoe {
                break;
            }
        }

        aoe_impact_events.write(AoeImpactEvent {
            center: (cx, cy),
            radius,
            hit_count: spatial_cache.impact_count,
        });
    }

    // ── 生命周期：无敌刚消失的单位发一条日志 ──
    for entity in removed_invulnerable.read() {
        tracing::debug!(
            system = %system_name,
            entity = ?entity,
            "invulnerability removed"
        );
    }
}

// ============================================================
// 一个更精简的版本：用自定义 SystemParam 替代裸 Query
// ============================================================

/// 带 MessageReader 的版本——先读取外部伤害事件再结算 AOE。
/// 展示 MessageReader + 自定义 param 的组合。
#[allow(clippy::too_many_arguments)]
fn resolve_aoe_explosions_v2(
    // 用 ParamSet 包裹自定义 param 和弹幕查询
    mut queries: ParamSet<(
        Query<
            (&'static mut AoeProjectile, &'static Position, Entity),
            (Without<Dead>, Without<Resolved>),
        >,
        AliveCombatants<'_, '_>,
    )>,

    // 读取其他系统发来的伤害事件（用于连锁反应等）
    mut incoming_damage: MessageReader<'_, '_, DamageEvent>,

    mut damage_events: MessageWriter<'_, DamageEvent>,
    mut death_events: MessageWriter<'_, DeathEvent>,
    mut aoe_impact_events: MessageWriter<'_, AoeImpactEvent>,

    config: Res<'_, CombatConfig>,
    mut stats: ResMut<'_, CombatStatistics>,
    difficulty: Option<Res<'_, DifficultyModifier>>,

    mut spatial_cache: Local<'_, SpatialCache>,
    commands: Commands<'_, '_>,
    removed_invulnerable: RemovedComponents<'_, '_, Invulnerable>,
    system_name: SystemName,
) {
    // 先消费外部伤害事件，标记需要连锁爆炸的弹幕
    let mut chain_targets: SmallVec<[Entity; PENDING_CAPACITY]> = SmallVec::new();
    for event in incoming_damage.read() {
        chain_targets.push(event.source);
    }

    let damage_mult = difficulty
        .map(|d| d.damage_multiplier)
        .unwrap_or(DEFAULT_DIFFICULTY_MULTIPLIER);

    let mut pending: SmallVec<
        [(Entity, (f32, f32), f32, f32, Faction); PENDING_CAPACITY],
    > = SmallVec::new();

    for (mut projectile, pos, entity) in queries.p0().iter_mut() {
        let should_explode = projectile.exploded || chain_targets.contains(&entity);
        if !should_explode {
            continue;
        }
        pending.push((
            entity,
            (pos.0, pos.1),
            projectile.radius,
            projectile.base_damage,
            projectile.faction,
        ));
        commands.entity(entity).insert(Resolved);
    }

    // 用自定义 param 的内部 query
    let combatants = queries.p1();
    for (proj_entity, (cx, cy), radius, base_damage, faction) in pending {
        spatial_cache.nearby.clear();
        spatial_cache.impact_count = 0;
        let radius_sq = radius * radius;

        for (mut health, pos, target_faction, statuses, target_entity) in
            combatants.query.iter_mut()
        {
            let dx = pos.0 - cx;
            let dy = pos.1 - cy;
            let dist_sq = dx * dx + dy * dy;

            if dist_sq > radius_sq {
                continue;
            }

            if !config.friendly_fire && *target_faction == faction {
                continue;
            }

            let dist = dist_sq.sqrt();
            let falloff = (1.0 - dist / radius).max(MIN_DAMAGE_FALLOFF);
            let raw = base_damage * falloff;
            let is_critical = statuses
                .map(|s| s.contains(&StatusKind::Burning))
                .unwrap_or(false);
            let dmg = raw * damage_mult * if is_critical { 1.5 } else { 1.0 };

            health.current -= dmg;
            stats.total_damage_dealt += dmg;

            damage_events.write(DamageEvent {
                target: target_entity,
                amount: dmg,
                source: proj_entity,
                is_critical,
            });

            spatial_cache.nearby.push(target_entity);
            spatial_cache.impact_count += 1;

            if health.current <= 0.0 {
                commands.entity(target_entity).insert(Dead);
                death_events.write(DeathEvent {
                    entity: target_entity,
                    killer: proj_entity,
                });
                stats.total_kills += 1;
            }

            if spatial_cache.impact_count >= config.max_targets_per_aoe {
                break;
            }
        }

        aoe_impact_events.write(AoeImpactEvent {
            center: (cx, cy),
            radius,
            hit_count: spatial_cache.impact_count,
        });
    }

    for entity in removed_invulnerable.read() {
        tracing::debug!(
            system = %system_name,
            entity = ?entity,
            "invulnerability removed"
        );
    }
}
