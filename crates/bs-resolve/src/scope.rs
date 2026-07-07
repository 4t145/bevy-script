//! Lexical scopes for local bindings (let / param / for / match).
//!
//! Scopes form a parent-linked chain. Each scope holds a set of name → LocalId
//! mappings. Looking up a name walks from the innermost scope outward.

use std::collections::HashMap;

use bs_ast::span::Span;

/// Uniquely identifies a local binding within a single resolution pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalId(pub u32);

/// A local variable binding.
#[derive(Debug, Clone)]
pub struct Local {
    pub id: LocalId,
    pub name: String,
    pub mutable: bool,
    pub span: Span,
}

/// A scope in the scope chain. Scopes are identified by their index in the
/// `Resolver`'s scope arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeId(pub u32);

/// A lexical scope.
#[derive(Debug, Default)]
pub struct Scope {
    /// Parent scope, if any. `None` for the root scope.
    pub parent: Option<ScopeId>,
    /// Bindings in this scope.
    pub bindings: HashMap<String, Local>,
}

impl Scope {
    /// Create a new scope with the given parent.
    pub fn new(parent: Option<ScopeId>) -> Self {
        Self {
            parent,
            bindings: HashMap::new(),
        }
    }

    /// Define a binding in this scope. If the name already exists, it is
    /// shadowed (the old binding is replaced).
    pub fn define(&mut self, name: String, local: Local) {
        self.bindings.insert(name, local);
    }

    /// Look up a name in this scope only (no parent walk).
    pub fn get_local(&self, name: &str) -> Option<&Local> {
        self.bindings.get(name)
    }
}

/// A scope arena — stores all scopes for a resolution pass and allows
/// parent-linked lookup.
#[derive(Debug, Default)]
pub struct ScopeChain {
    scopes: Vec<Scope>,
}

impl ScopeChain {
    /// Create a new empty scope chain.
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a new root scope (no parent).
    pub fn push_root(&mut self) -> ScopeId {
        let id = ScopeId(self.scopes.len() as u32);
        self.scopes.push(Scope::new(None));
        id
    }

    /// Push a new child scope.
    pub fn push(&mut self, parent: ScopeId) -> ScopeId {
        let id = ScopeId(self.scopes.len() as u32);
        self.scopes.push(Scope::new(Some(parent)));
        id
    }

    /// Define a binding in a scope.
    pub fn define(&mut self, scope: ScopeId, name: String, local: Local) {
        self.scopes[scope.0 as usize].define(name, local);
    }

    /// Look up a name by walking the scope chain from `scope` upward.
    pub fn lookup(&self, scope: ScopeId, name: &str) -> Option<&Local> {
        let mut current = Some(scope);
        while let Some(id) = current {
            let s = &self.scopes[id.0 as usize];
            if let Some(local) = s.get_local(name) {
                return Some(local);
            }
            current = s.parent;
        }
        None
    }

    /// Get a scope by id.
    pub fn get(&self, id: ScopeId) -> &Scope {
        &self.scopes[id.0 as usize]
    }

    /// Get a scope by id, mutably.
    pub fn get_mut(&mut self, id: ScopeId) -> &mut Scope {
        &mut self.scopes[id.0 as usize]
    }
}
