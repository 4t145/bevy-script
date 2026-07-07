//! Place — MIR 中的内存位置路径。
//!
//! 一个 `Place` 指向某个局部变量（或其字段/解引用/索引），是借用检查器
//! 操作的核心抽象。
//!
//! # 示例
//!
//! ```text
//! x          → Place { local: 1, projection: [] }
//! x.field    → Place { local: 1, projection: [Field("field")] }
//! x.0        → Place { local: 1, projection: [TupleIndex(0)] }
//! *r         → Place { local: 2, projection: [Deref] }
//! x.f.g      → Place { local: 1, projection: [Field("f"), Field("g")] }
//! arr[i]     → Place { local: 1, projection: [Index(local_i)] }
//! ```

use bs_ast::ident::Ident;
use bs_resolve::DefId;

use super::local::Local;

/// 内存位置 — 一个 local 加上一串 projection。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub local: Local,
    pub projection: Vec<ProjectionElem>,
}

/// Place 的一个 projection 元素。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProjectionElem {
    /// `*r` — 解引用
    Deref,
    /// `.field` — 结构体字段
    Field(Ident),
    /// `.0` / `.1` — 元组索引
    TupleIndex(u32),
    /// `[local]` — 运行时索引（local 存储索引值）
    Index(Local),
    /// 从枚举值提取第 `variant_idx` 个变体的 payload。
    /// `enum_def_id` 标识枚举类型，`variant_idx` 是变体索引。
    /// 后端负责检查判别式是否匹配，然后提取 payload 字段。
    Downcast {
        enum_def_id: DefId,
        variant_idx: u32,
    },
}

impl ProjectionElem {
    /// 语义相等 — 忽略 span，只比较语义内容。
    ///
    /// `Field(Ident { name: "a", span: ... })` 和 `Field(Ident { name: "a", span: ... })`
    /// 语义相等，即使 span 不同。
    pub fn semantic_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ProjectionElem::Deref, ProjectionElem::Deref) => true,
            (ProjectionElem::Field(a), ProjectionElem::Field(b)) => a.name == b.name,
            (ProjectionElem::TupleIndex(a), ProjectionElem::TupleIndex(b)) => a == b,
            (ProjectionElem::Index(a), ProjectionElem::Index(b)) => a == b,
            (
                ProjectionElem::Downcast {
                    enum_def_id: a,
                    variant_idx: ai,
                },
                ProjectionElem::Downcast {
                    enum_def_id: b,
                    variant_idx: bi,
                },
            ) => a == b && ai == bi,
            _ => false,
        }
    }
}

impl Place {
    /// 创建一个只指向 local 的 place。
    pub fn local(local: Local) -> Self {
        Self {
            local,
            projection: Vec::new(),
        }
    }

    /// 追加一个 projection，返回新 place。
    pub fn project(&self, elem: ProjectionElem) -> Self {
        let mut new = self.clone();
        new.projection.push(elem);
        new
    }

    /// 是否有解引用 projection。
    pub fn is_indirect(&self) -> bool {
        self.projection
            .iter()
            .any(|p| matches!(p, ProjectionElem::Deref))
    }

    /// 检查是否与另一个 place 重叠。
    ///
    /// 两个 place 重叠如果一个是另一个的前缀（或相等）。
    /// `x.f` 与 `x` 重叠（因为 `x` 包含 `x.f`），
    /// 但 `x.f` 与 `x.g` 不重叠（不同字段）。
    ///
    /// 比较时忽略 `Ident` 的 span — 只比较字段名。
    pub fn overlaps(&self, other: &Self) -> bool {
        if self.local != other.local {
            return false;
        }
        let min_len = self.projection.len().min(other.projection.len());
        for i in 0..min_len {
            if !self.projection[i].semantic_eq(&other.projection[i]) {
                return false;
            }
        }
        true
    }

    /// 是否是 `other` 的前缀（或相等）。
    pub fn is_prefix_of(&self, other: &Self) -> bool {
        if self.local != other.local {
            return false;
        }
        if self.projection.len() > other.projection.len() {
            return false;
        }
        for i in 0..self.projection.len() {
            if !self.projection[i].semantic_eq(&other.projection[i]) {
                return false;
            }
        }
        true
    }

    /// 诊断显示。
    pub fn display(&self, name: &str) -> String {
        let mut s = name.to_string();
        for elem in &self.projection {
            match elem {
                ProjectionElem::Field(name) => {
                    s.push('.');
                    s.push_str(&name.name);
                }
                ProjectionElem::TupleIndex(i) => {
                    s.push_str(&format!(".{i}"));
                }
                ProjectionElem::Deref => {
                    s = format!("*{s}");
                }
                ProjectionElem::Index(_) => {
                    s = format!("{s}[..]");
                }
                ProjectionElem::Downcast { variant_idx, .. } => {
                    s = format!("{s}(downcast {variant_idx})");
                }
            }
        }
        s
    }
}
