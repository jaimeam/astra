//! Module- and item-level checking: definition passes, import resolution,
//! functions, tests and impl blocks.

use std::collections::HashSet;

use super::{type_expr_to_name, ImplInfo, Type, TypeChecker};
use crate::diagnostics::{error_codes, Diagnostic, DiagnosticBag, Edit, Note, Suggestion};
use crate::parser::ast::*;

impl TypeChecker {
    /// Check a module
    pub fn check_module(&mut self, module: &Module) -> Result<(), DiagnosticBag> {
        // Pass 1: local type-level definitions, so signatures can refer to
        // types declared later in the file.
        for item in &module.items {
            match item {
                Item::TypeDef(def) => self.env.register_type(def.clone()),
                Item::EnumDef(def) => self.env.register_enum(def.clone()),
                Item::TraitDef(def) => self.env.register_trait(def.clone()),
                Item::EffectDef(def) => {
                    self.effect_ops
                        .insert(def.name.clone(), def.operations.clone());
                }
                _ => {}
            }
        }

        // Pass 2: imports (types first, so local signatures can use them).
        for item in &module.items {
            if let Item::Import(import) = item {
                self.validate_import_path(import);
                if !import.public {
                    if let ImportKind::Items(items) = &import.kind {
                        for item_name in items {
                            self.imports
                                .push((item_name.clone(), import.span.clone(), false));
                        }
                    }
                }
                self.resolve_import(import);
            }
        }

        // Pass 3: enum constructors, function signatures, trait impls.
        for item in &module.items {
            match item {
                Item::EnumDef(def) => self.register_enum_constructors(def),
                Item::FnDef(def) => {
                    self.env.register_fn(def.clone());
                    if def.name != "main" {
                        self.defined_fns
                            .push((def.name.clone(), def.span.clone(), def.visibility));
                    }
                    let fn_ty = self.signature_type(def, def.visibility == Visibility::Private);
                    if !def.type_params.is_empty() {
                        self.generic_fns.insert(def.name.clone());
                    }
                    self.env.define(def.name.clone(), fn_ty);
                }
                Item::ImplBlock(impl_block) => {
                    let type_name = type_expr_to_name(&impl_block.target_type);
                    self.trait_impls
                        .insert((impl_block.trait_name.clone(), type_name));
                    let target = self.resolve_type_expr(&impl_block.target_type);
                    self.impls.push(ImplInfo {
                        target,
                        methods: impl_block.methods.clone(),
                    });
                }
                _ => {}
            }
        }

        // Pass 4: check bodies.
        for item in &module.items {
            self.check_item(item);
        }
        self.flush_unknown_types(&module.span.file);

        // W0002: unused imports
        let unused_modules: Vec<(String, crate::diagnostics::Span)> = self
            .module_imports
            .iter()
            .filter(|(_, _, provided)| !provided.iter().any(|n| self.called_fns.contains(n)))
            .map(|(n, s, _)| (n.clone(), s.clone()))
            .collect();
        for (name, span) in unused_modules {
            self.imports.push((name, span, false));
        }
        let used_types = self.used_type_names.borrow().clone();
        for (name, span, used) in &self.imports {
            if !*used && !used_types.contains(name) {
                self.diagnostics.push(
                    Diagnostic::warning(error_codes::warnings::UNUSED_IMPORT)
                        .message(format!("Unused import `{}`", name))
                        .span(span.clone())
                        .note(Note::new("remove this import if it is no longer needed"))
                        .suggestion(
                            Suggestion::new("Remove this import")
                                .with_edit(Edit::new(span.clone(), "")),
                        )
                        .build(),
                );
            }
        }

        // W0008: unused private functions
        for (name, span, visibility) in &self.defined_fns {
            if matches!(visibility, Visibility::Private)
                && !self.called_fns.contains(name)
                && !name.starts_with('_')
            {
                self.diagnostics.push(
                    Diagnostic::warning(error_codes::warnings::UNUSED_FUNCTION)
                        .message(format!("Function `{}` is defined but never used", name))
                        .span(span.clone())
                        .note(Note::new(
                            "if this is intentional, prefix the name with `_` or make it `public`",
                        ))
                        .build(),
                );
            }
        }

        if self.diagnostics.has_errors() {
            Err(self.diagnostics.clone())
        } else {
            Ok(())
        }
    }

    /// Get diagnostics (including non-error diagnostics like warnings)
    pub fn diagnostics(&self) -> &DiagnosticBag {
        &self.diagnostics
    }

    /// The function type of a definition. A private function without a
    /// return annotation gets a type variable inferred from its body.
    fn signature_type(&mut self, def: &FnDef, infer_ret: bool) -> Type {
        let old = self.current_type_params.clone();
        for tp in &def.type_params {
            self.current_type_params.insert(tp.clone());
        }
        let params: Vec<Type> = def
            .params
            .iter()
            .map(|p| self.resolve_type_expr(&p.ty))
            .collect();
        let ret = match &def.return_type {
            Some(t) => self.resolve_type_expr(t),
            None if infer_ret => self.fresh(),
            None => Type::Unit,
        };
        self.current_type_params = old;
        Type::Function {
            params,
            ret: Box::new(ret),
            effects: def.effects.clone(),
        }
    }

    fn register_enum_constructors(&mut self, def: &EnumDef) {
        let old = self.current_type_params.clone();
        for tp in &def.type_params {
            self.current_type_params.insert(tp.clone());
        }
        let args = def
            .type_params
            .iter()
            .map(|t| Type::TypeParam(t.clone()))
            .collect();
        let enum_type = Type::Named(def.name.clone(), args);
        for variant in &def.variants {
            let ty = if variant.fields.is_empty() {
                enum_type.clone()
            } else {
                Type::Function {
                    params: variant
                        .fields
                        .iter()
                        .map(|f| self.resolve_type_expr(&f.ty))
                        .collect(),
                    ret: Box::new(enum_type.clone()),
                    effects: vec![],
                }
            };
            if !def.type_params.is_empty() {
                self.generic_fns.insert(variant.name.clone());
            }
            self.env.define(variant.name.clone(), ty);
        }
        self.current_type_params = old;
    }

    /// Parse the module named by `segments` (on disk, or the embedded stdlib).
    fn load_module(&self, segments: &[String]) -> Option<Module> {
        let (source, path) = match self.resolve_module_path(segments) {
            Some(p) => (std::fs::read_to_string(&p).ok()?, p),
            None => {
                if segments.first().map(|s| s.as_str()) == Some("std") && segments.len() == 2 {
                    let src = crate::stdlib::embedded_source(&segments[1])?;
                    (
                        src.to_string(),
                        std::path::PathBuf::from(format!("stdlib/{}.astra", segments[1])),
                    )
                } else {
                    return None;
                }
            }
        };
        let source_file = crate::parser::span::SourceFile::new(path, source);
        let lexer = crate::parser::lexer::Lexer::new(&source_file);
        let mut parser = crate::parser::parser::Parser::new(lexer, source_file.clone());
        parser.parse_module().ok()
    }

    /// Register the type-level definitions of `module` and, transitively,
    /// of the modules it imports (so imported signatures resolve).
    fn register_module_types(&mut self, module: &Module, visited: &mut HashSet<String>) {
        for item in &module.items {
            match item {
                Item::TypeDef(def) => {
                    if self.env.lookup_type(&def.name).is_none() {
                        self.env.register_type(def.clone());
                    }
                }
                Item::EnumDef(def) => {
                    if self.env.lookup_enum(&def.name).is_none() {
                        self.env.register_enum(def.clone());
                    }
                }
                Item::TraitDef(def) => {
                    if self.env.lookup_trait(&def.name).is_none() {
                        self.env.register_trait(def.clone());
                    }
                }
                Item::Import(import) => {
                    let key = import.path.segments.join(".");
                    if visited.insert(key) {
                        if let Some(m) = self.load_module(&import.path.segments) {
                            self.register_module_types(&m, visited);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Resolve an import: register the imported names with their real types.
    /// `import a.b` (and `import a.b as c`) bring every item of the module
    /// into scope unqualified, exactly as the interpreter does.
    fn resolve_import(&mut self, import: &ImportDecl) {
        let segments = &import.path.segments;
        let module_key = segments.join(".");
        let names: Option<Vec<String>> = match &import.kind {
            ImportKind::Items(names) => Some(names.clone()),
            _ => None,
        };

        let module = if self.resolved_modules.contains(&module_key) && names.is_none() {
            return;
        } else {
            self.resolved_modules.insert(module_key.clone());
            self.load_module(segments)
        };

        let Some(module) = module else {
            let std_unknown = segments.len() >= 2
                && segments[0] == "std"
                && !super::KNOWN_STDLIB_MODULES.contains(&segments[1].as_str());
            if !std_unknown {
                self.diagnostics.push(
                    Diagnostic::error(error_codes::syntax::MODULE_NOT_FOUND)
                        .message(format!("Module not found: `{}`", module_key))
                        .span(import.span.clone())
                        .note(Note::new(
                            "modules are resolved relative to the file, the working directory and the project root (astra.toml)",
                        ))
                        .build(),
                );
            }
            if let Some(names) = names {
                for n in names {
                    self.env.define(n, Type::Unknown);
                }
            }
            return;
        };

        let mut visited = HashSet::new();
        visited.insert(module_key.clone());
        self.register_module_types(&module, &mut visited);

        if names.is_none() && !import.public {
            let display = match &import.kind {
                ImportKind::Alias(a) => a.clone(),
                _ => segments.last().cloned().unwrap_or_default(),
            };
            let provided = module
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::FnDef(d) => Some(d.name.clone()),
                    _ => None,
                })
                .collect();
            self.module_imports
                .push((display, import.span.clone(), provided));
        }

        let wanted = |name: &str| names.as_ref().is_none_or(|ns| ns.iter().any(|n| n == name));
        let mut found: HashSet<String> = HashSet::new();
        for item in &module.items {
            match item {
                Item::FnDef(def) if wanted(&def.name) => {
                    found.insert(def.name.clone());
                    let ty = self.signature_type(def, false);
                    if !def.type_params.is_empty() {
                        self.generic_fns.insert(def.name.clone());
                    }
                    self.env.define(def.name.clone(), ty);
                }
                Item::TypeDef(def) if wanted(&def.name) => {
                    found.insert(def.name.clone());
                }
                Item::TraitDef(def) if wanted(&def.name) => {
                    found.insert(def.name.clone());
                }
                Item::EffectDef(def) if wanted(&def.name) => {
                    found.insert(def.name.clone());
                    self.effect_ops
                        .insert(def.name.clone(), def.operations.clone());
                }
                Item::EnumDef(def) => {
                    if wanted(&def.name) {
                        found.insert(def.name.clone());
                    }
                    // Variant constructors are only in scope when named
                    // explicitly (or with a whole-module import), matching
                    // the interpreter.
                    let mut sub = def.clone();
                    sub.variants.retain(|v| wanted(&v.name));
                    for v in &sub.variants {
                        found.insert(v.name.clone());
                    }
                    if !sub.variants.is_empty() {
                        self.register_enum_constructors(&sub);
                    }
                }
                _ => {}
            }
        }

        if let Some(names) = names {
            for n in names {
                if !found.contains(&n) {
                    self.diagnostics.push(
                        Diagnostic::error(error_codes::types::UNKNOWN_IDENTIFIER)
                            .message(format!("Module `{}` has no item `{}`", module_key, n))
                            .span(import.span.clone())
                            .build(),
                    );
                    self.env.define(n, Type::Unknown);
                }
            }
        }
    }

    /// Check a single item
    fn check_item(&mut self, item: &Item) {
        match item {
            Item::Import(_) | Item::TraitDef(_) | Item::EffectDef(_) => {}
            Item::TypeDef(def) => self.check_typedef(def),
            Item::EnumDef(def) => self.check_enumdef(def),
            Item::FnDef(def) => self.check_fndef(def, false),
            Item::ImplBlock(impl_block) => {
                if let Some(trait_def) = self.env.lookup_trait(&impl_block.trait_name).cloned() {
                    let impl_method_names: HashSet<String> =
                        impl_block.methods.iter().map(|m| m.name.clone()).collect();
                    for trait_method in &trait_def.methods {
                        if !impl_method_names.contains(&trait_method.name) {
                            self.diagnostics.push(
                                Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                                    .message(format!(
                                        "Missing method `{}` required by trait `{}`",
                                        trait_method.name, impl_block.trait_name
                                    ))
                                    .span(impl_block.span.clone())
                                    .build(),
                            );
                        }
                    }
                }
                let target = self.resolve_type_expr(&impl_block.target_type);
                let saved = self.self_type.replace(target);
                for method in &impl_block.methods {
                    self.check_fndef(method, true);
                }
                self.self_type = saved;
            }
            Item::Test(test) => self.check_test_body(&test.body),
            Item::Property(prop) => self.check_test_body(&prop.body),
        }
    }

    fn check_typedef(&mut self, def: &TypeDef) {
        let old = self.current_type_params.clone();
        for tp in &def.type_params {
            self.current_type_params.insert(tp.clone());
        }
        let resolved = self.resolve_type_expr(&def.value);
        self.current_type_params = old;
        if let Some(invariant) = &def.invariant {
            let mut inv_env = self.env.child();
            inv_env.define("self".to_string(), resolved);
            let mut effects = HashSet::new();
            let inv_ty = self.check_expr_with_effects(invariant, &inv_env, &mut effects);
            if !self.subst.unify(&inv_ty, &Type::Bool) {
                self.diagnostics.push(
                    Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                        .message(format!(
                            "Type invariant for `{}` must be a Bool expression, found {}",
                            def.name,
                            super::format_type(&self.subst.apply(&inv_ty))
                        ))
                        .span(def.span.clone())
                        .build(),
                );
            }
        }
    }

    fn check_enumdef(&mut self, def: &EnumDef) {
        let mut seen_variants = HashSet::new();
        for variant in &def.variants {
            if !seen_variants.insert(&variant.name) {
                self.diagnostics.push(
                    Diagnostic::error(error_codes::types::DUPLICATE_FIELD)
                        .message(format!(
                            "Duplicate variant `{}` in enum `{}`",
                            variant.name, def.name
                        ))
                        .span(variant.span.clone())
                        .build(),
                );
            }
            let mut seen_fields = HashSet::new();
            for field in &variant.fields {
                if !seen_fields.insert(&field.name) {
                    self.diagnostics.push(
                        Diagnostic::error(error_codes::types::DUPLICATE_FIELD)
                            .message(format!(
                                "Duplicate field `{}` in variant `{}`",
                                field.name, variant.name
                            ))
                            .span(field.span.clone())
                            .build(),
                    );
                }
            }
        }
        let old = self.current_type_params.clone();
        for tp in &def.type_params {
            self.current_type_params.insert(tp.clone());
        }
        for variant in &def.variants {
            for field in &variant.fields {
                let _ = self.resolve_type_expr(&field.ty);
            }
        }
        self.current_type_params = old;
    }

    fn check_fndef(&mut self, def: &FnDef, is_impl_method: bool) {
        let mut fn_env = self.env.child();
        self.push_lint_scope();

        let old_type_params = self.current_type_params.clone();
        for tp in &def.type_params {
            self.current_type_params.insert(tp.clone());
            fn_env.define(tp.clone(), Type::TypeParam(tp.clone()));
        }

        for param in &def.params {
            let ty = self.resolve_type_expr(&param.ty);
            if let Some(ref pattern) = param.pattern {
                fn_env.define(param.name.clone(), ty.clone());
                self.bind_pattern(pattern, &ty, &mut fn_env, false);
            } else {
                fn_env.define_var(param.name.clone(), ty, false);
                self.lint_define_var(&param.name, &param.span);
            }
        }

        let ret = match &def.return_type {
            Some(t) => self.resolve_type_expr(t),
            None if is_impl_method => Type::Unit,
            None => match self.env.lookup(&def.name) {
                Some(Type::Function { ret, .. }) => (**ret).clone(),
                _ => Type::Unit,
            },
        };

        let mut contract_effects = HashSet::new();
        for req in &def.requires {
            let t = self.check_expr_with_effects(req, &fn_env, &mut contract_effects);
            self.expect_type(&t, &Type::Bool, req.span(), "Precondition (`requires`)");
        }

        let mut effects_used = HashSet::new();
        self.return_stack.push(ret.clone());
        let unit_ret = self.subst.apply(&ret) == Type::Unit;
        let body_ty = self.check_block(&def.body, &mut fn_env, &mut effects_used, unit_ret);
        self.return_stack.pop();

        if !unit_ret {
            let body_resolved = self.subst.apply(&body_ty);
            if def.body.expr.is_none() && body_resolved == Type::Unit {
                self.diagnostics.push(
                    Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                        .message(format!(
                            "Function `{}` must return `{}`, but its body ends without a value",
                            def.name,
                            super::format_type(&self.subst.apply(&ret))
                        ))
                        .span(def.span.clone())
                        .note(Note::new(
                            "end the body with an expression of the return type, or `return` a value",
                        ))
                        .build(),
                );
            } else {
                let at = def
                    .body
                    .expr
                    .as_ref()
                    .map(|e| e.span().clone())
                    .unwrap_or_else(|| def.span.clone());
                self.expect_type(
                    &body_ty,
                    &ret,
                    &at,
                    &format!("Return value of `{}`", def.name),
                );
            }
        }

        if !def.ensures.is_empty() {
            let mut ens_env = fn_env.clone();
            ens_env.define("result".to_string(), self.subst.apply(&ret));
            for ens in &def.ensures {
                let t = self.check_expr_with_effects(ens, &ens_env, &mut contract_effects);
                self.expect_type(&t, &Type::Bool, ens.span(), "Postcondition (`ensures`)");
            }
        }

        self.pop_lint_scope();
        self.current_type_params = old_type_params;

        // C4: Effect enforcement - check that used effects are declared
        let declared_effects: HashSet<String> = def.effects.iter().cloned().collect();
        let mut used: Vec<&String> = effects_used.iter().collect();
        used.sort();
        for used_effect in used {
            if !declared_effects.contains(used_effect) {
                let mut all: Vec<String> = effects_used.iter().cloned().collect();
                all.sort();
                self.diagnostics.push(
                    Diagnostic::error(error_codes::effects::EFFECT_NOT_DECLARED)
                        .message(format!(
                            "Effect `{}` used but not declared in function `{}`",
                            used_effect, def.name
                        ))
                        .span(def.span.clone())
                        .note(Note::new(format!(
                            "function `{}` must declare `effects({})` or remove this call",
                            def.name, used_effect
                        )))
                        .suggestion(Suggestion::new(format!(
                            "Add `effects({})` to the function signature",
                            all.join(", ")
                        )))
                        .build(),
                );
            }
        }
    }

    fn check_test_body(&mut self, body: &Block) {
        let mut test_env = self.env.child();
        let mut effects_used = HashSet::new();
        self.push_lint_scope();
        self.check_block(body, &mut test_env, &mut effects_used, true);
        self.pop_lint_scope();
    }
}
