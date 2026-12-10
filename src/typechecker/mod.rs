//! Type checker for Astra
//!
//! Implements type checking, inference, exhaustiveness checking, effect enforcement,
//! and lint checks (W0001-W0007).

use crate::diagnostics::{Diagnostic, DiagnosticBag, Edit, Note, Span, Suggestion};
use crate::parser::ast::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

mod access;
mod builtin_calls;
mod builtins;
mod calls;
mod expr;
mod items;
mod methods;
mod operators;
mod patterns;
mod reporting;

/// Format a Type as a human-readable string for suggestions.
fn format_type(ty: &Type) -> String {
    match ty {
        Type::Unit => "Unit".to_string(),
        Type::Int => "Int".to_string(),
        Type::Float => "Float".to_string(),
        Type::Bool => "Bool".to_string(),
        Type::Text => "Text".to_string(),
        Type::Json => "Json".to_string(),
        Type::Option(inner) => format!("Option[{}]", format_type(inner)),
        Type::Result(ok, err) => format!("Result[{}, {}]", format_type(ok), format_type(err)),
        Type::List(inner) => format!("List[{}]", format_type(inner)),
        Type::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(format_type).collect();
            format!("({})", parts.join(", "))
        }
        Type::Record(fields) => {
            // Keep diagnostics readable: large records are abbreviated.
            const SHOWN: usize = 4;
            let parts: Vec<String> = fields
                .iter()
                .take(SHOWN)
                .map(|(k, v)| format!("{}: {}", k, format_type(v)))
                .collect();
            if fields.len() > SHOWN {
                format!("{{ {}, ... ({} fields) }}", parts.join(", "), fields.len())
            } else {
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Type::Function {
            params,
            ret,
            effects,
        } => {
            let param_str: Vec<String> = params.iter().map(format_type).collect();
            let fx = if effects.is_empty() {
                String::new()
            } else {
                format!(" effects({})", effects.join(", "))
            };
            format!("({}) -> {}{}", param_str.join(", "), format_type(ret), fx)
        }
        Type::Named(name, args) => {
            if args.is_empty() {
                name.clone()
            } else {
                let arg_str: Vec<String> = args.iter().map(format_type).collect();
                format!("{}[{}]", name, arg_str.join(", "))
            }
        }
        Type::TypeParam(name) => name.clone(),
        Type::Var(_) => "_".to_string(),
        Type::Unknown => "Unknown".to_string(),
    }
}

/// Get the span of a TypeExpr.
pub(crate) fn type_expr_span(ty: &TypeExpr) -> Span {
    match ty {
        TypeExpr::Named { span, .. }
        | TypeExpr::Record { span, .. }
        | TypeExpr::Function { span, .. }
        | TypeExpr::Tuple { span, .. } => span.clone(),
    }
}

/// Extract a simple name from a TypeExpr (for trait impl tracking).
fn type_expr_to_name(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Named { name, .. } => name.clone(),
        TypeExpr::Tuple { .. } => "Tuple".to_string(),
        TypeExpr::Record { .. } => "Record".to_string(),
        TypeExpr::Function { .. } => "Function".to_string(),
    }
}

/// Compute Levenshtein edit distance between two strings.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let m = a.len();
    let n = b.len();

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, val) in dp[0].iter_mut().enumerate().take(n + 1) {
        *val = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    dp[m][n]
}

/// Find the closest candidate to `name` within a small edit distance.
pub(crate) fn closest_name<'a>(name: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let max_distance = 3.min(name.len().div_ceil(2)).max(1);
    candidates
        .iter()
        .filter(|c| **c != name)
        .map(|c| (*c, edit_distance(name, c)))
        .filter(|(_, d)| *d <= max_distance)
        .min_by_key(|(_, d)| *d)
        .map(|(c, _)| c)
}

/// Find the most similar name in the environment to the given unknown name.
/// Returns `Some(name)` if a name within edit distance 3 exists, `None` otherwise.
fn find_similar_name(name: &str, env: &TypeEnv) -> Option<String> {
    let mut best: Option<(String, usize)> = None;
    let max_distance = 3.min(name.len().div_ceil(2));

    for candidate in env.bindings.keys() {
        if candidate == name {
            continue;
        }
        let dist = edit_distance(name, candidate);
        if dist <= max_distance && best.as_ref().is_none_or(|(_, d)| dist < *d) {
            best = Some((candidate.clone(), dist));
        }
    }

    // Also check parent environments
    if let Some(ref parent) = env.parent {
        if let Some(parent_suggestion) = find_similar_name(name, parent) {
            let parent_dist = edit_distance(name, &parent_suggestion);
            if best.as_ref().is_none_or(|(_, d)| parent_dist < *d) {
                return Some(parent_suggestion);
            }
        }
    }

    best.map(|(name, _)| name)
}

/// Tracks a variable definition for unused-variable lint (W0001)
#[derive(Debug, Clone)]
struct VarBinding {
    name: String,
    span: Span,
    used: bool,
}

/// Tracks lint state within a scope
#[derive(Debug, Clone, Default)]
struct LintScope {
    /// Variables defined in this scope, with usage tracking
    vars: Vec<VarBinding>,
    /// Set of variable names already defined in this scope (for shadowing detection)
    defined_names: HashSet<String>,
}

/// Built-in types
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    /// Unit type
    Unit,
    /// Integer type
    Int,
    /// Float type
    Float,
    /// Boolean type
    Bool,
    /// Text/string type
    Text,
    /// Function type
    Function {
        params: Vec<Type>,
        ret: Box<Type>,
        effects: Vec<String>,
    },
    /// Record type
    Record(Vec<(String, Type)>),
    /// Named type (user-defined or generic)
    Named(String, Vec<Type>),
    /// Option type
    Option(Box<Type>),
    /// Result type
    Result(Box<Type>, Box<Type>),
    /// Type variable (for inference)
    Var(TypeVarId),
    /// Type parameter (generic, e.g., `T` in `fn id\[T\](x: T) -> T`)
    TypeParam(String),
    /// List type
    List(Box<Type>),
    /// Tuple type
    Tuple(Vec<Type>),
    /// JSON dynamic type (represents any JSON-compatible value)
    Json,
    /// Unknown type (for error recovery)
    Unknown,
}

/// Type variable identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeVarId(pub u32);

impl Type {
    /// `Map[K, V]`
    pub fn map(k: Type, v: Type) -> Type {
        Type::Named("Map".to_string(), vec![k, v])
    }

    /// `Set[T]`
    pub fn set(t: Type) -> Type {
        Type::Named("Set".to_string(), vec![t])
    }
}

// =============================================================================
// v1.1: Hindley-Milner type inference with constraint-based unification
// =============================================================================

/// Substitution map for type variable resolution (union-find).
/// Maps type variable IDs to their resolved types.
#[derive(Debug, Clone, Default)]
pub struct Substitution {
    /// Resolved type variable bindings
    bindings: HashMap<TypeVarId, Type>,
    /// Counter for generating fresh type variables
    next_var: u32,
}

impl Substitution {
    pub fn new() -> Self {
        Self {
            bindings: HashMap::new(),
            next_var: 0,
        }
    }

    /// Generate a fresh type variable
    pub fn fresh_var(&mut self) -> Type {
        let id = TypeVarId(self.next_var);
        self.next_var += 1;
        Type::Var(id)
    }

    /// Look up the current binding for a type variable, following chains
    pub fn resolve(&self, ty: &Type) -> Type {
        match ty {
            Type::Var(id) => {
                if let Some(bound) = self.bindings.get(id) {
                    self.resolve(bound)
                } else {
                    ty.clone()
                }
            }
            _ => ty.clone(),
        }
    }

    /// Apply substitution to a type, resolving all type variables
    pub fn apply(&self, ty: &Type) -> Type {
        match ty {
            Type::Var(id) => {
                if let Some(bound) = self.bindings.get(id) {
                    self.apply(bound)
                } else {
                    ty.clone()
                }
            }
            Type::Option(inner) => Type::Option(Box::new(self.apply(inner))),
            Type::Result(ok, err) => {
                Type::Result(Box::new(self.apply(ok)), Box::new(self.apply(err)))
            }
            Type::List(inner) => Type::List(Box::new(self.apply(inner))),
            Type::Tuple(elems) => Type::Tuple(elems.iter().map(|e| self.apply(e)).collect()),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.apply(v)))
                    .collect(),
            ),
            Type::Function {
                params,
                ret,
                effects,
            } => Type::Function {
                params: params.iter().map(|p| self.apply(p)).collect(),
                ret: Box::new(self.apply(ret)),
                effects: effects.clone(),
            },
            Type::Named(name, args) => {
                Type::Named(name.clone(), args.iter().map(|a| self.apply(a)).collect())
            }
            _ => ty.clone(),
        }
    }

    /// Unify two types, updating the substitution.
    /// Returns true on success, false if the types are incompatible.
    pub fn unify(&mut self, a: &Type, b: &Type) -> bool {
        let a = self.resolve(a);
        let b = self.resolve(b);

        // Same type — trivially unifies
        if a == b {
            return true;
        }

        // Unknown matches anything. It is only produced after an error has
        // already been reported, so this never hides a real mismatch.
        if a == Type::Unknown || b == Type::Unknown {
            return true;
        }

        // Bind type variables
        if let Type::Var(id) = &a {
            if !self.occurs_in(*id, &b) {
                self.bindings.insert(*id, b);
                return true;
            }
            return false; // occurs check failure
        }
        if let Type::Var(id) = &b {
            if !self.occurs_in(*id, &a) {
                self.bindings.insert(*id, a);
                return true;
            }
            return false;
        }

        // Json is the explicit dynamic type: compatible with anything.
        if a == Type::Json || b == Type::Json {
            return true;
        }

        // Structural unification. Type parameters are rigid: inside a generic
        // body `T` only unifies with itself (or a type variable).
        match (&a, &b) {
            (Type::Option(a_inner), Type::Option(b_inner)) => self.unify(a_inner, b_inner),
            (Type::Result(a_ok, a_err), Type::Result(b_ok, b_err)) => {
                self.unify(a_ok, b_ok) && self.unify(a_err, b_err)
            }
            (Type::List(a_inner), Type::List(b_inner)) => self.unify(a_inner, b_inner),
            (Type::Tuple(a_elems), Type::Tuple(b_elems)) => {
                a_elems.len() == b_elems.len()
                    && a_elems
                        .iter()
                        .zip(b_elems.iter())
                        .all(|(x, y)| self.unify(x, y))
            }
            (Type::Record(a_fields), Type::Record(b_fields)) => {
                // For records, check that all fields in a exist in b and vice versa
                if a_fields.len() != b_fields.len() {
                    return false;
                }
                for (name, a_ty) in a_fields {
                    if let Some((_, b_ty)) = b_fields.iter().find(|(n, _)| n == name) {
                        if !self.unify(a_ty, b_ty) {
                            return false;
                        }
                    } else {
                        return false;
                    }
                }
                true
            }
            (
                Type::Function {
                    params: p1,
                    ret: r1,
                    ..
                },
                Type::Function {
                    params: p2,
                    ret: r2,
                    ..
                },
            ) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2.iter()).all(|(a, b)| self.unify(a, b))
                    && self.unify(r1, r2)
            }
            (Type::Named(n1, args1), Type::Named(n2, args2)) => {
                n1 == n2
                    && args1.len() == args2.len()
                    && args1
                        .iter()
                        .zip(args2.iter())
                        .all(|(a, b)| self.unify(a, b))
            }
            _ => false,
        }
    }

    /// Occurs check: does type variable `id` appear in `ty`?
    fn occurs_in(&self, id: TypeVarId, ty: &Type) -> bool {
        let ty = self.resolve(ty);
        match &ty {
            Type::Var(other_id) => id == *other_id,
            Type::Option(inner) | Type::List(inner) => self.occurs_in(id, inner),
            Type::Result(ok, err) => self.occurs_in(id, ok) || self.occurs_in(id, err),
            Type::Tuple(elems) => elems.iter().any(|e| self.occurs_in(id, e)),
            Type::Record(fields) => fields.iter().any(|(_, t)| self.occurs_in(id, t)),
            Type::Function { params, ret, .. } => {
                params.iter().any(|p| self.occurs_in(id, p)) || self.occurs_in(id, ret)
            }
            Type::Named(_, args) => args.iter().any(|a| self.occurs_in(id, a)),
            _ => false,
        }
    }

    /// Instantiate a type scheme by replacing TypeParams with fresh type variables.
    /// This is the "inst" operation in HM: when using a polymorphic value,
    /// each type parameter gets a fresh type variable.
    pub fn instantiate(&mut self, ty: &Type, param_map: &mut HashMap<String, Type>) -> Type {
        match ty {
            Type::TypeParam(name) => {
                if let Some(existing) = param_map.get(name) {
                    existing.clone()
                } else {
                    let fresh = self.fresh_var();
                    param_map.insert(name.clone(), fresh.clone());
                    fresh
                }
            }
            Type::Option(inner) => Type::Option(Box::new(self.instantiate(inner, param_map))),
            Type::Result(ok, err) => Type::Result(
                Box::new(self.instantiate(ok, param_map)),
                Box::new(self.instantiate(err, param_map)),
            ),
            Type::List(inner) => Type::List(Box::new(self.instantiate(inner, param_map))),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|e| self.instantiate(e, param_map))
                    .collect(),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.instantiate(v, param_map)))
                    .collect(),
            ),
            Type::Function {
                params,
                ret,
                effects,
            } => Type::Function {
                params: params
                    .iter()
                    .map(|p| self.instantiate(p, param_map))
                    .collect(),
                ret: Box::new(self.instantiate(ret, param_map)),
                effects: effects.clone(),
            },
            Type::Named(name, args) => Type::Named(
                name.clone(),
                args.iter()
                    .map(|a| self.instantiate(a, param_map))
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }
}

/// Type environment for tracking bindings
#[derive(Debug, Clone, Default)]
pub struct TypeEnv {
    /// Variable types
    bindings: HashMap<String, Type>,
    /// Type definitions
    type_defs: HashMap<String, TypeDef>,
    /// Enum definitions
    enum_defs: HashMap<String, EnumDef>,
    /// Function definitions
    fn_defs: HashMap<String, FnDef>,
    /// Trait definitions
    trait_defs: HashMap<String, TraitDef>,
    /// Names bound with `let mut` in this scope
    mutables: HashSet<String>,
    /// Parent environment
    parent: Option<Box<TypeEnv>>,
}

impl TypeEnv {
    /// Create a new empty environment
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a child environment
    pub fn child(&self) -> Self {
        Self {
            bindings: HashMap::new(),
            type_defs: HashMap::new(),
            enum_defs: HashMap::new(),
            fn_defs: HashMap::new(),
            trait_defs: HashMap::new(),
            mutables: HashSet::new(),
            parent: Some(Box::new(self.clone())),
        }
    }

    /// Define a variable's type
    pub fn define(&mut self, name: String, ty: Type) {
        self.bindings.insert(name, ty);
    }

    /// Define a variable, recording whether it may be reassigned.
    pub fn define_var(&mut self, name: String, ty: Type, mutable: bool) {
        if mutable {
            self.mutables.insert(name.clone());
        } else {
            self.mutables.remove(&name);
        }
        self.bindings.insert(name, ty);
    }

    /// Whether `name` is a mutable binding (`None` if it is not a variable).
    pub fn is_mutable(&self, name: &str) -> Option<bool> {
        if self.bindings.contains_key(name) {
            return Some(self.mutables.contains(name));
        }
        self.parent.as_ref().and_then(|p| p.is_mutable(name))
    }

    /// Look up a variable's type
    pub fn lookup(&self, name: &str) -> Option<&Type> {
        self.bindings
            .get(name)
            .or_else(|| self.parent.as_ref().and_then(|p| p.lookup(name)))
    }

    /// Register a type definition
    pub fn register_type(&mut self, def: TypeDef) {
        self.type_defs.insert(def.name.clone(), def);
    }

    /// Register an enum definition
    pub fn register_enum(&mut self, def: EnumDef) {
        self.enum_defs.insert(def.name.clone(), def);
    }

    /// Register a function definition
    pub fn register_fn(&mut self, def: FnDef) {
        self.fn_defs.insert(def.name.clone(), def);
    }

    /// Look up a type definition
    pub fn lookup_type(&self, name: &str) -> Option<&TypeDef> {
        self.type_defs
            .get(name)
            .or_else(|| self.parent.as_ref().and_then(|p| p.lookup_type(name)))
    }

    /// Look up an enum definition
    pub fn lookup_enum(&self, name: &str) -> Option<&EnumDef> {
        self.enum_defs
            .get(name)
            .or_else(|| self.parent.as_ref().and_then(|p| p.lookup_enum(name)))
    }

    /// Look up a function definition
    pub fn lookup_fn(&self, name: &str) -> Option<&FnDef> {
        self.fn_defs
            .get(name)
            .or_else(|| self.parent.as_ref().and_then(|p| p.lookup_fn(name)))
    }

    /// Register a trait definition
    pub fn register_trait(&mut self, def: TraitDef) {
        self.trait_defs.insert(def.name.clone(), def);
    }

    /// Look up a trait definition
    pub fn lookup_trait(&self, name: &str) -> Option<&TraitDef> {
        self.trait_defs
            .get(name)
            .or_else(|| self.parent.as_ref().and_then(|p| p.lookup_trait(name)))
    }
}

/// The kind of type being matched, used for exhaustiveness checking
#[derive(Debug, Clone)]
enum MatchTypeKind {
    /// Option type: must cover Some(_) and None
    Option,
    /// Result type: must cover Ok(_) and Err(_)
    Result,
    /// Bool type: must cover true and false
    Bool,
    /// User-defined enum: must cover all variants
    Enum {
        _name: String,
        variants: Vec<String>,
    },
    /// Unknown or unconstrained type (skip exhaustiveness)
    Other,
}

/// Known standard library module names (must correspond to stdlib/*.astra files)
pub(crate) const KNOWN_STDLIB_MODULES: &[&str] = &[
    "collections",
    "core",
    "datetime",
    "db",
    "error",
    "io",
    "iter",
    "json",
    "list",
    "math",
    "option",
    "path",
    "prelude",
    "regex",
    "result",
    "string",
];

/// Type checker
pub struct TypeChecker {
    /// Current environment
    env: TypeEnv,
    /// Diagnostics collected during checking
    diagnostics: DiagnosticBag,
    /// Stack of lint scopes for tracking variable usage
    lint_scopes: Vec<LintScope>,
    /// Import names defined at module level, with usage tracking
    imports: Vec<(String, Span, bool)>,
    /// Set of type parameter names in the current generic context
    current_type_params: HashSet<String>,
    /// Trait implementations: maps (trait_name, type_name) -> true
    trait_impls: HashSet<(String, String)>,
    /// Defined private function names and their spans (for unused function detection)
    defined_fns: Vec<(String, Span, Visibility)>,
    /// Functions that have been referenced/called
    called_fns: HashSet<String>,
    /// B1: Search paths for resolving imports
    search_paths: Vec<std::path::PathBuf>,
    /// B1: Already-resolved modules to prevent infinite recursion
    resolved_modules: HashSet<String>,
    /// v1.1: Substitution for HM type inference unification
    subst: Substitution,
    /// Return type of the enclosing function/lambda (innermost last)
    return_stack: Vec<Type>,
    /// Functions (and enum constructors) with type parameters; instantiated
    /// with fresh type variables at each use.
    generic_fns: HashSet<String>,
    /// Trait implementations with their resolved target types
    impls: Vec<ImplInfo>,
    /// Operations of user-defined effects
    effect_ops: HashMap<String, Vec<TraitMethod>>,
    /// Type that `Self` refers to (inside impl blocks)
    self_type: Option<Type>,
    /// Unknown type names found while resolving annotations
    unknown_types: RefCell<Vec<(String, Span)>>,
    /// Aliases currently being expanded (guards recursive type aliases)
    alias_stack: RefCell<Vec<String>>,
    /// Type names referenced in annotations (marks type imports as used)
    used_type_names: RefCell<HashSet<String>>,
    /// Whole-module imports: (display name, span, names they bring in)
    module_imports: Vec<(String, Span, Vec<String>)>,
    /// Unknown-type diagnostics already emitted (deduplication)
    reported_unknown_types: HashSet<String>,
}

/// A trait implementation known to the checker.
#[derive(Debug, Clone)]
pub(crate) struct ImplInfo {
    pub target: Type,
    pub methods: Vec<FnDef>,
}

impl TypeChecker {
    /// Create a new type checker
    pub fn new() -> Self {
        Self {
            env: TypeEnv::new(),
            diagnostics: DiagnosticBag::new(),
            lint_scopes: Vec::new(),
            imports: Vec::new(),
            current_type_params: HashSet::new(),
            trait_impls: HashSet::new(),
            defined_fns: Vec::new(),
            called_fns: HashSet::new(),
            search_paths: Vec::new(),
            resolved_modules: HashSet::new(),
            subst: Substitution::new(),
            return_stack: Vec::new(),
            generic_fns: HashSet::new(),
            impls: Vec::new(),
            effect_ops: HashMap::new(),
            self_type: None,
            unknown_types: RefCell::new(Vec::new()),
            alias_stack: RefCell::new(Vec::new()),
            reported_unknown_types: HashSet::new(),
            module_imports: Vec::new(),
            used_type_names: RefCell::new(HashSet::new()),
        }
    }

    /// A fresh type variable.
    pub(crate) fn fresh(&mut self) -> Type {
        self.subst.fresh_var()
    }

    /// Expand a `Named` type that refers to a type alias (only produced for
    /// recursive aliases, which are resolved lazily).
    pub(crate) fn expand_alias(&self, ty: &Type) -> Type {
        if let Type::Named(name, args) = ty {
            if let Some(def) = self.env.lookup_type(name).cloned() {
                if self.alias_stack.borrow().contains(name) {
                    return ty.clone();
                }
                self.alias_stack.borrow_mut().push(name.clone());
                let resolved = self.resolve_type_expr(&def.value);
                self.alias_stack.borrow_mut().pop();
                let mapping: HashMap<String, Type> = def
                    .type_params
                    .iter()
                    .cloned()
                    .zip(args.iter().cloned())
                    .collect();
                return self.substitute_type_params(&resolved, &mapping);
            }
        }
        ty.clone()
    }

    /// B1: Add a search path for module resolution
    pub fn add_search_path(&mut self, path: std::path::PathBuf) {
        self.search_paths.push(path);
    }

    /// B1: Resolve import path segments to a filesystem path
    fn resolve_module_path(&self, segments: &[String]) -> Option<std::path::PathBuf> {
        let relative = segments.join("/") + ".astra";

        // Map `std.*` imports to `stdlib/*`
        let stdlib_relative =
            if segments.first().map(|s| s.as_str()) == Some("std") && segments.len() > 1 {
                let mut stdlib_segments = vec!["stdlib".to_string()];
                stdlib_segments.extend(segments[1..].iter().cloned());
                Some(stdlib_segments.join("/") + ".astra")
            } else {
                None
            };

        for search_path in &self.search_paths {
            let candidate = search_path.join(&relative);
            if candidate.exists() {
                return Some(candidate);
            }
            if let Some(ref stdlib_rel) = stdlib_relative {
                let candidate = search_path.join(stdlib_rel);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        // Check relative to cwd
        let candidate = std::path::PathBuf::from(&relative);
        if candidate.exists() {
            return Some(candidate);
        }
        if let Some(ref stdlib_rel) = stdlib_relative {
            let candidate = std::path::PathBuf::from(stdlib_rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    }

    /// Push a new lint scope
    /// Validate that an import path resolves to a known module.
    /// For `std.*` imports, checks against the known stdlib module list.
    fn validate_import_path(&mut self, import: &ImportDecl) {
        let segments = &import.path.segments;
        if segments.len() >= 2 && segments[0] == "std" {
            let module_name = &segments[1];
            if !KNOWN_STDLIB_MODULES.contains(&module_name.as_str()) {
                let available: Vec<&str> = KNOWN_STDLIB_MODULES
                    .iter()
                    .copied()
                    .filter(|m| {
                        // Suggest modules with similar names (simple prefix match)
                        m.starts_with(&module_name[..1.min(module_name.len())])
                    })
                    .collect();
                let mut diag =
                    Diagnostic::error(crate::diagnostics::error_codes::syntax::MODULE_NOT_FOUND)
                        .message(format!("Module not found: `std.{}`", module_name))
                        .span(import.span.clone());

                if !available.is_empty() {
                    let suggestions_text = available
                        .iter()
                        .map(|m| format!("std.{}", m))
                        .collect::<Vec<_>>()
                        .join(", ");
                    diag = diag.note(Note::new(format!(
                        "available std modules: {}",
                        suggestions_text
                    )));
                } else {
                    let all_modules = KNOWN_STDLIB_MODULES
                        .iter()
                        .map(|m| format!("std.{}", m))
                        .collect::<Vec<_>>()
                        .join(", ");
                    diag = diag.note(Note::new(format!("available std modules: {}", all_modules)));
                }

                self.diagnostics.push(diag.build());
            }
        }
    }

    fn push_lint_scope(&mut self) {
        self.lint_scopes.push(LintScope::default());
    }

    /// Pop a lint scope and emit W0001 warnings for unused variables
    fn pop_lint_scope(&mut self) {
        if let Some(scope) = self.lint_scopes.pop() {
            for binding in &scope.vars {
                if !binding.used && !binding.name.starts_with('_') {
                    self.diagnostics.push(
                        Diagnostic::warning(
                            crate::diagnostics::error_codes::warnings::UNUSED_VARIABLE,
                        )
                        .message(format!("Unused variable `{}`", binding.name))
                        .span(binding.span.clone())
                        .note(Note::new(format!(
                            "prefix with `_` to suppress this warning: `_{}`",
                            binding.name
                        )))
                        .suggestion(
                            Suggestion::new(format!("Rename to `_{}`", binding.name)).with_edit(
                                Edit::new(binding.span.clone(), format!("_{}", binding.name)),
                            ),
                        )
                        .build(),
                    );
                }
            }
        }
    }

    /// Record a variable definition in the current lint scope.
    /// Also checks for shadowing (W0006).
    fn lint_define_var(&mut self, name: &str, span: &Span) {
        // W0006: Check for shadowing in current scope
        if let Some(scope) = self.lint_scopes.last() {
            if scope.defined_names.contains(name) && !name.starts_with('_') {
                self.diagnostics.push(
                    Diagnostic::warning(
                        crate::diagnostics::error_codes::warnings::SHADOWED_BINDING,
                    )
                    .message(format!(
                        "Variable `{}` shadows a previous binding in the same scope",
                        name
                    ))
                    .span(span.clone())
                    .build(),
                );
            }
        }

        if let Some(scope) = self.lint_scopes.last_mut() {
            scope.vars.push(VarBinding {
                name: name.to_string(),
                span: span.clone(),
                used: false,
            });
            scope.defined_names.insert(name.to_string());
        }
    }

    /// Mark a variable as used across all lint scopes (innermost first)
    fn lint_use_var(&mut self, name: &str) {
        for scope in self.lint_scopes.iter_mut().rev() {
            for binding in scope.vars.iter_mut().rev() {
                if binding.name == name {
                    binding.used = true;
                    return;
                }
            }
        }
        // Also mark imports as used
        for import in self.imports.iter_mut() {
            if import.0 == name {
                import.2 = true;
                return;
            }
        }
    }

    /// C2: Check exhaustiveness of a match expression
    fn check_match_exhaustiveness(
        &mut self,
        scrutinee_ty: &Type,
        patterns: &[&Pattern],
        match_span: &Span,
        env: &TypeEnv,
    ) {
        // Determine the kind of type being matched
        let match_kind = self.infer_match_kind(scrutinee_ty, patterns, env);

        // Check for wildcard or catch-all patterns first
        #[allow(clippy::redundant_closure)]
        if patterns.iter().any(|p| is_catch_all(p)) {
            // W0005: Wildcard match — warn when the type is known and all
            // variants could be explicitly listed
            if let Some(wildcard_pat) = patterns
                .iter()
                .find(|p| matches!(p, Pattern::Wildcard { .. }))
            {
                let type_name = match &match_kind {
                    MatchTypeKind::Option => Some("Option"),
                    MatchTypeKind::Result => Some("Result"),
                    MatchTypeKind::Bool => Some("Bool"),
                    MatchTypeKind::Enum { .. } => Some("enum"),
                    MatchTypeKind::Other => None,
                };
                if let Some(name) = type_name {
                    let span = match wildcard_pat {
                        Pattern::Wildcard { span, .. } => span.clone(),
                        _ => match_span.clone(),
                    };
                    self.diagnostics.push(
                        Diagnostic::warning(
                            crate::diagnostics::error_codes::warnings::WILDCARD_MATCH,
                        )
                        .message(format!(
                            "Wildcard pattern `_` on {} type could hide unhandled variants",
                            name
                        ))
                        .span(span)
                        .note(Note::new(
                            "consider matching all variants explicitly to catch future additions",
                        ))
                        .build(),
                    );
                }
            }
            return; // Wildcard/identifier pattern covers everything
        }

        let missing = match match_kind {
            MatchTypeKind::Option => {
                let mut covered = HashSet::new();
                for pat in patterns {
                    if let Pattern::Variant { name, .. } = pat {
                        covered.insert(name.as_str());
                    }
                }
                let mut missing = Vec::new();
                if !covered.contains("Some") {
                    missing.push("Some(_)".to_string());
                }
                if !covered.contains("None") {
                    missing.push("None".to_string());
                }
                missing
            }
            MatchTypeKind::Result => {
                let mut covered = HashSet::new();
                for pat in patterns {
                    if let Pattern::Variant { name, .. } = pat {
                        covered.insert(name.as_str());
                    }
                }
                let mut missing = Vec::new();
                if !covered.contains("Ok") {
                    missing.push("Ok(_)".to_string());
                }
                if !covered.contains("Err") {
                    missing.push("Err(_)".to_string());
                }
                missing
            }
            MatchTypeKind::Bool => {
                let mut has_true = false;
                let mut has_false = false;
                for pat in patterns {
                    if let Pattern::BoolLit { value, .. } = pat {
                        if *value {
                            has_true = true;
                        } else {
                            has_false = true;
                        }
                    }
                }
                let mut missing = Vec::new();
                if !has_true {
                    missing.push("true".to_string());
                }
                if !has_false {
                    missing.push("false".to_string());
                }
                missing
            }
            MatchTypeKind::Enum { variants, .. } => {
                let covered: HashSet<&str> = patterns
                    .iter()
                    .filter_map(|p| match p {
                        Pattern::Variant { name, .. } => Some(name.as_str()),
                        _ => None,
                    })
                    .collect();
                variants
                    .iter()
                    .filter(|v| !covered.contains(v.as_str()))
                    .cloned()
                    .collect()
            }
            MatchTypeKind::Other => {
                // Can't check exhaustiveness for unknown types
                return;
            }
        };

        if !missing.is_empty() {
            let missing_display = missing.join(", ");
            let suggestion_text = missing
                .iter()
                .map(|m| format!("    {} => ???", m))
                .collect::<Vec<_>>()
                .join("\n");

            self.diagnostics.push(
                Diagnostic::error(crate::diagnostics::error_codes::types::NON_EXHAUSTIVE_MATCH)
                    .message(format!(
                        "Non-exhaustive match: missing pattern(s) `{}`",
                        missing_display
                    ))
                    .span(match_span.clone())
                    .suggestion(Suggestion::new(format!(
                        "Add missing case(s):\n{}",
                        suggestion_text
                    )))
                    .build(),
            );
        }
    }

    /// Infer what kind of type is being matched based on the scrutinee type and patterns
    fn infer_match_kind(
        &self,
        scrutinee_ty: &Type,
        patterns: &[&Pattern],
        env: &TypeEnv,
    ) -> MatchTypeKind {
        // First, try to determine from the scrutinee type
        match scrutinee_ty {
            Type::Option(_) => return MatchTypeKind::Option,
            Type::Result(_, _) => return MatchTypeKind::Result,
            Type::Bool => return MatchTypeKind::Bool,
            Type::Named(name, _) => {
                if let Some(enum_def) = env.lookup_enum(name) {
                    return MatchTypeKind::Enum {
                        _name: name.clone(),
                        variants: enum_def.variants.iter().map(|v| v.name.clone()).collect(),
                    };
                }
            }
            _ => {}
        }

        // If type is Unknown, infer from patterns
        let variant_names: Vec<&str> = patterns
            .iter()
            .filter_map(|p| match p {
                Pattern::Variant { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();

        // Check for Option patterns
        if variant_names.iter().any(|n| *n == "Some" || *n == "None") {
            return MatchTypeKind::Option;
        }

        // Check for Result patterns
        if variant_names.iter().any(|n| *n == "Ok" || *n == "Err") {
            return MatchTypeKind::Result;
        }

        // Check for Bool patterns
        if patterns
            .iter()
            .any(|p| matches!(p, Pattern::BoolLit { .. }))
        {
            return MatchTypeKind::Bool;
        }

        // Check for user-defined enum patterns
        if let Some(first_variant) = variant_names.first() {
            // Search enum definitions for a match
            if let Some(enum_def) = self.find_enum_containing_variant(first_variant, env) {
                return MatchTypeKind::Enum {
                    _name: enum_def.name.clone(),
                    variants: enum_def.variants.iter().map(|v| v.name.clone()).collect(),
                };
            }
        }

        MatchTypeKind::Other
    }

    /// Find an enum definition that contains the given variant name
    fn find_enum_containing_variant(&self, variant: &str, env: &TypeEnv) -> Option<EnumDef> {
        // Search in the current environment's enum defs
        for enum_def in env.enum_defs.values() {
            if enum_def.variants.iter().any(|v| v.name == variant) {
                return Some(enum_def.clone());
            }
        }
        // Search in parent
        if let Some(parent) = &env.parent {
            return self.find_enum_containing_variant(variant, parent);
        }
        None
    }

    fn resolve_type_expr(&self, ty: &TypeExpr) -> Type {
        match ty {
            TypeExpr::Named {
                name, args, span, ..
            } => {
                let resolved_args: Vec<Type> =
                    args.iter().map(|a| self.resolve_type_expr(a)).collect();
                match name.as_str() {
                    "Int" => Type::Int,
                    "Float" => Type::Float,
                    "Bool" => Type::Bool,
                    "Text" => Type::Text,
                    "Unit" => Type::Unit,
                    "Json" => Type::Json,
                    "Option" if args.len() == 1 => Type::Option(Box::new(resolved_args[0].clone())),
                    "Result" if args.len() == 2 => Type::Result(
                        Box::new(resolved_args[0].clone()),
                        Box::new(resolved_args[1].clone()),
                    ),
                    "List" if args.len() == 1 => Type::List(Box::new(resolved_args[0].clone())),
                    "Map" if args.len() == 2 => {
                        Type::map(resolved_args[0].clone(), resolved_args[1].clone())
                    }
                    "Set" if args.len() == 1 => Type::set(resolved_args[0].clone()),
                    "Self" => match &self.self_type {
                        Some(t) => t.clone(),
                        None => Type::TypeParam("Self".to_string()),
                    },
                    _ => {
                        if self.current_type_params.contains(name) && args.is_empty() {
                            return Type::TypeParam(name.clone());
                        }
                        self.used_type_names.borrow_mut().insert(name.clone());
                        if let Some(type_def) = self.env.lookup_type(name).cloned() {
                            // Recursive alias: keep it nominal, expand lazily.
                            if self.alias_stack.borrow().contains(name) {
                                return Type::Named(name.clone(), resolved_args);
                            }
                            self.alias_stack.borrow_mut().push(name.clone());
                            let body = self.resolve_type_expr_with_params(&type_def);
                            self.alias_stack.borrow_mut().pop();
                            let mapping: HashMap<String, Type> = type_def
                                .type_params
                                .iter()
                                .cloned()
                                .zip(resolved_args)
                                .collect();
                            return self.substitute_type_params(&body, &mapping);
                        }
                        let known = self.env.lookup_enum(name).is_some()
                            || self.env.lookup_trait(name).is_some()
                            || matches!(
                                name.as_str(),
                                "Map" | "Set" | "Option" | "Result" | "List" | "Future"
                            );
                        if !known {
                            let mut unknown = self.unknown_types.borrow_mut();
                            if !unknown.iter().any(|(n, s)| n == name && s == span) {
                                unknown.push((name.clone(), span.clone()));
                            }
                            return Type::Unknown;
                        }
                        Type::Named(name.clone(), resolved_args)
                    }
                }
            }
            TypeExpr::Record { fields, .. } => Type::Record(
                fields
                    .iter()
                    .map(|f| (f.name.clone(), self.resolve_type_expr(&f.ty)))
                    .collect(),
            ),
            TypeExpr::Function {
                params,
                ret,
                effects,
                ..
            } => Type::Function {
                params: params.iter().map(|p| self.resolve_type_expr(p)).collect(),
                ret: Box::new(self.resolve_type_expr(ret)),
                effects: effects.clone(),
            },
            TypeExpr::Tuple { elements, .. } => {
                Type::Tuple(elements.iter().map(|e| self.resolve_type_expr(e)).collect())
            }
        }
    }

    /// Resolve a type alias body with its own type parameters in scope.
    fn resolve_type_expr_with_params(&self, def: &TypeDef) -> Type {
        if def.type_params.is_empty() {
            return self.resolve_type_expr(&def.value);
        }
        // Type parameters of the alias resolve to `TypeParam`; they are
        // substituted by the caller.
        let mut scoped = TypeChecker::new();
        scoped.env = self.env.clone();
        scoped.current_type_params = def.type_params.iter().cloned().collect();
        *scoped.alias_stack.borrow_mut() = self.alias_stack.borrow().clone();
        let resolved = scoped.resolve_type_expr(&def.value);
        self.unknown_types
            .borrow_mut()
            .extend(scoped.unknown_types.borrow().iter().cloned());
        resolved
    }

    /// Report E1012 for type names that resolve to nothing.
    /// Only names written in `current_file` are reported: an unknown type
    /// inside an imported module is that module's error, reported when it
    /// is checked itself.
    fn flush_unknown_types(&mut self, current_file: &std::path::Path) {
        let canon =
            |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let current = canon(current_file);
        let unknown: Vec<(String, Span)> = self.unknown_types.borrow_mut().drain(..).collect();
        for (name, span) in unknown {
            if span.file != current_file && canon(&span.file) != current {
                continue;
            }
            let key = format!("{}@{:?}", name, span);
            if !self.reported_unknown_types.insert(key) {
                continue;
            }
            self.diagnostics.push(
                Diagnostic::error(crate::diagnostics::error_codes::types::UNKNOWN_TYPE)
                    .message(format!("Unknown type `{}`", name))
                    .span(span)
                    .note(Note::new(
                        "define it with `type`/`enum`, import it, or check the spelling",
                    ))
                    .build(),
            );
        }
    }

    /// Substitute TypeParam references with provided types.
    pub(crate) fn substitute_type_params(&self, ty: &Type, params: &HashMap<String, Type>) -> Type {
        match ty {
            Type::TypeParam(name) => params.get(name).cloned().unwrap_or_else(|| ty.clone()),
            Type::Named(name, args) if params.contains_key(name) && args.is_empty() => {
                params[name].clone()
            }
            Type::Option(inner) => {
                Type::Option(Box::new(self.substitute_type_params(inner, params)))
            }
            Type::Result(ok, err) => Type::Result(
                Box::new(self.substitute_type_params(ok, params)),
                Box::new(self.substitute_type_params(err, params)),
            ),
            Type::List(inner) => Type::List(Box::new(self.substitute_type_params(inner, params))),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|e| self.substitute_type_params(e, params))
                    .collect(),
            ),
            Type::Record(fields) => Type::Record(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.substitute_type_params(v, params)))
                    .collect(),
            ),
            Type::Function {
                params: p,
                ret,
                effects,
            } => Type::Function {
                params: p
                    .iter()
                    .map(|t| self.substitute_type_params(t, params))
                    .collect(),
                ret: Box::new(self.substitute_type_params(ret, params)),
                effects: effects.clone(),
            },
            Type::Named(name, args) => Type::Named(
                name.clone(),
                args.iter()
                    .map(|a| self.substitute_type_params(a, params))
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }
}

impl Default for TypeChecker {
    fn default() -> Self {
        Self::new()
    }
}

/// Check if a pattern is a catch-all (wildcard or plain identifier binding)
fn is_catch_all(pattern: &Pattern) -> bool {
    matches!(pattern, Pattern::Wildcard { .. } | Pattern::Ident { .. })
}

/// Check exhaustiveness of pattern matching (public API)
pub fn check_exhaustiveness(
    scrutinee_type: &Type,
    patterns: &[Pattern],
) -> Result<(), Vec<String>> {
    // Check for catch-all
    if patterns.iter().any(is_catch_all) {
        return Ok(());
    }

    let missing = match scrutinee_type {
        Type::Option(_) => {
            let mut covered = HashSet::new();
            for pat in patterns {
                if let Pattern::Variant { name, .. } = pat {
                    covered.insert(name.as_str());
                }
            }
            let mut missing = Vec::new();
            if !covered.contains("Some") {
                missing.push("Some(_)".to_string());
            }
            if !covered.contains("None") {
                missing.push("None".to_string());
            }
            missing
        }
        Type::Result(_, _) => {
            let mut covered = HashSet::new();
            for pat in patterns {
                if let Pattern::Variant { name, .. } = pat {
                    covered.insert(name.as_str());
                }
            }
            let mut missing = Vec::new();
            if !covered.contains("Ok") {
                missing.push("Ok(_)".to_string());
            }
            if !covered.contains("Err") {
                missing.push("Err(_)".to_string());
            }
            missing
        }
        Type::Bool => {
            let mut has_true = false;
            let mut has_false = false;
            for pat in patterns {
                if let Pattern::BoolLit { value, .. } = pat {
                    if *value {
                        has_true = true;
                    } else {
                        has_false = true;
                    }
                }
            }
            let mut missing = Vec::new();
            if !has_true {
                missing.push("true".to_string());
            }
            if !has_false {
                missing.push("false".to_string());
            }
            missing
        }
        _ => return Ok(()),
    };

    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing)
    }
}
#[cfg(test)]
mod soundness_tests;
#[cfg(test)]
mod tests;
