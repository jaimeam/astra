//! Execution environment for the Astra interpreter.

use std::collections::HashMap;
use std::rc::Rc;

use super::value::Value;

/// Execution environment using a scope stack for O(1) scope creation.
///
/// Scopes are reference-counted so that cloning an environment (done when a
/// lambda captures it and when a closure is called) costs one pointer copy per
/// scope instead of copying every binding. A scope is copied only when it is
/// written while shared (copy-on-write via `Rc::make_mut`).
#[derive(Debug, Clone, Default)]
pub struct Environment {
    /// Stack of variable binding scopes (top = innermost scope)
    scopes: Vec<Rc<HashMap<String, Value>>>,
    /// Indices of scopes that start a top-level function call. Top-level
    /// functions run on the caller's scope stack, so a name found below the
    /// innermost frame start belongs to a caller, not to the current body.
    frame_starts: Vec<usize>,
}

impl Environment {
    /// Create a new environment with one empty scope
    pub fn new() -> Self {
        Self {
            scopes: vec![Rc::new(HashMap::new())],
            frame_starts: Vec::new(),
        }
    }

    /// Push a new empty scope onto the stack (O(1))
    pub fn push_scope(&mut self) {
        self.scopes.push(Rc::new(HashMap::new()));
    }

    /// Push a scope that starts the body of a top-level function call.
    pub fn push_frame_scope(&mut self) {
        self.frame_starts.push(self.scopes.len());
        self.push_scope();
    }

    /// Pop the top scope off the stack (O(1))
    pub fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
            if self.frame_starts.last() == Some(&self.scopes.len()) {
                self.frame_starts.pop();
            }
        }
    }

    /// Define a variable in the top scope
    pub fn define(&mut self, name: String, value: Value) {
        if let Some(top) = self.scopes.last_mut() {
            Rc::make_mut(top).insert(name, value);
        }
    }

    /// Look up a variable, searching from top scope to bottom
    pub fn lookup(&self, name: &str) -> Option<&Value> {
        for scope in self.scopes.iter().rev() {
            if let Some(val) = scope.get(name) {
                return Some(val);
            }
        }
        None
    }

    /// True when `name` is bound in a local scope of the code running now:
    /// not the global scope (top-level functions, imports) and not a scope
    /// of a caller below the innermost top-level function frame.
    pub fn is_local(&self, name: &str) -> bool {
        let floor = self.frame_starts.last().copied().unwrap_or(1).max(1);
        for (depth, scope) in self.scopes.iter().enumerate().rev() {
            if depth < floor {
                return false;
            }
            if scope.contains_key(name) {
                return true;
            }
        }
        false
    }

    /// Update a mutable variable, searching from top scope to bottom
    pub fn update(&mut self, name: &str, value: Value) -> bool {
        match self.lookup_mut(name) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    /// Mutable access to a variable's value, searching from top scope to bottom.
    /// The scope holding it is unshared first, so other environments that
    /// captured it are not affected.
    pub fn lookup_mut(&mut self, name: &str) -> Option<&mut Value> {
        for scope in self.scopes.iter_mut().rev() {
            if scope.contains_key(name) {
                return Rc::make_mut(scope).get_mut(name);
            }
        }
        None
    }

    /// Check if the environment has no user-defined bindings
    /// (used to detect empty closure environments for top-level functions)
    pub fn is_empty(&self) -> bool {
        self.scopes.iter().all(|s| s.is_empty())
    }

    /// Get the number of scopes
    pub fn scope_depth(&self) -> usize {
        self.scopes.len()
    }
}
