//! 索引向量 — 用 newtype 索引而非 `usize`。
//!
//! 基于 rustc 的 `IndexVec`，但简化为自包含实现。

use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

/// 用 newtype `K` 索引的向量。
#[derive(Debug, Clone)]
pub struct IndexVec<K, V> {
    pub raw: Vec<V>,
    _marker: PhantomData<K>,
}

impl<K, V> Default for IndexVec<K, V> {
    fn default() -> Self {
        Self {
            raw: Vec::new(),
            _marker: PhantomData,
        }
    }
}

impl<K: Idx, V> IndexVec<K, V> {
    /// 创建空向量。
    pub fn new() -> Self {
        Self::default()
    }

    /// 添加元素，返回其索引。
    pub fn push(&mut self, val: V) -> K {
        let idx = K::new(self.raw.len());
        self.raw.push(val);
        idx
    }

    /// 当前长度。
    pub fn len(&self) -> usize {
        self.raw.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// 迭代所有 (index, value) 对。
    pub fn iter_enumerated(&self) -> impl Iterator<Item = (K, &V)> {
        self.raw.iter().enumerate().map(|(i, v)| (K::new(i), v))
    }

    /// 迭代所有 value 的引用。
    pub fn iter(&self) -> impl Iterator<Item = &V> {
        self.raw.iter()
    }

    /// 获取一个可访问的索引。
    pub fn next_index(&self) -> K {
        K::new(self.raw.len())
    }
}

impl<K: Idx, V> Index<K> for IndexVec<K, V> {
    type Output = V;
    fn index(&self, idx: K) -> &V {
        &self.raw[idx.index()]
    }
}

impl<K: Idx, V> IndexMut<K> for IndexVec<K, V> {
    fn index_mut(&mut self, idx: K) -> &mut V {
        &mut self.raw[idx.index()]
    }
}

/// 索引类型 trait — 将 newtype 转为 `usize`。
pub trait Idx: Copy + Eq + std::hash::Hash {
    fn new(idx: usize) -> Self;
    fn index(self) -> usize;
}
