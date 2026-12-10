//! Canonical formatter for Astra source code
//!
//! Produces a single, deterministic representation of any valid Astra program.

use crate::parser::ast::*;
use crate::parser::SourceFile;

/// Configuration for the formatter
#[derive(Debug, Clone)]
pub struct FormatConfig {
    /// Indentation string (default: 2 spaces)
    pub indent: String,
    /// Maximum line width before wrapping
    pub max_width: usize,
}

impl Default for FormatConfig {
    fn default() -> Self {
        Self {
            indent: "  ".to_string(),
            max_width: 100,
        }
    }
}

/// Formatter for Astra source code
pub struct Formatter {
    config: FormatConfig,
    output: String,
    indent_level: usize,
    /// Comments from the source, in order, still to be printed.
    comments: Vec<SourceComment>,
    next_comment: usize,
    /// Output length right after the last trailing comment was appended, so
    /// a second trailing comment is not glued onto the same line.
    trailing_at: Option<usize>,
}

/// A comment taken from the source text, ready to be printed again.
#[derive(Debug, Clone)]
struct SourceComment {
    /// Byte offset of the `#` in the source.
    start: usize,
    /// Comment text including the leading `#` or `##`, no trailing spaces.
    text: String,
    /// Code precedes the comment on its source line (`x = 1  # note`).
    trailing: bool,
}

impl Formatter {
    /// Create a new formatter with default configuration
    pub fn new() -> Self {
        Self::with_config(FormatConfig::default())
    }

    /// Create a new formatter with custom configuration
    pub fn with_config(config: FormatConfig) -> Self {
        Self {
            config,
            output: String::new(),
            indent_level: 0,
            comments: Vec::new(),
            next_comment: 0,
            trailing_at: None,
        }
    }

    /// Format a module and keep the comments found in `source`.
    ///
    /// The AST carries no comments, so they are re-lexed from the source and
    /// printed back by position: own-line comments go on their own line before
    /// the next item, statement, match arm or closing brace; trailing comments
    /// go at the end of the previous line. Comments inside an expression that
    /// the formatter puts on one line move to the next such point.
    pub fn format_module_with_source(&mut self, module: &Module, source: &SourceFile) -> String {
        self.comments = crate::parser::lexer::collect_comments(source)
            .into_iter()
            .map(|c| {
                let content = source.content();
                let line_start = content[..c.span.start].rfind('\n').map_or(0, |i| i + 1);
                let trailing = !content[line_start..c.span.start].trim().is_empty();
                SourceComment {
                    start: c.span.start,
                    text: c.text,
                    trailing,
                }
            })
            .collect();
        let output = self.format_module(module);
        self.comments.clear();
        output
    }

    /// Format a module and return the formatted source code
    pub fn format_module(&mut self, module: &Module) -> String {
        self.output.clear();
        self.indent_level = 0;
        self.next_comment = 0;
        self.trailing_at = None;

        // Comments above the module declaration
        while self.has_comment_before(module.name.span.start) {
            let text = self.comments[self.next_comment].text.clone();
            self.next_comment += 1;
            self.write(&text);
            self.newline();
        }

        // Module declaration
        self.write("module ");
        self.format_module_path(&module.name);
        self.newline();
        let first_item = module.items.first().map_or(usize::MAX, item_start);
        self.flush_trailing_comments(first_item);
        self.newline();

        // Items
        for (i, item) in module.items.iter().enumerate() {
            let start = item_start(item);
            self.flush_trailing_comments(start);
            if i > 0 {
                self.newline();
            }
            self.flush_comments(start);
            self.format_item(item);
        }

        // Comments after the last item
        self.flush_trailing_comments(usize::MAX);
        if self.has_comment_before(usize::MAX) {
            if !module.items.is_empty() {
                self.newline();
            }
            self.flush_comments(usize::MAX);
        }

        std::mem::take(&mut self.output)
    }

    fn format_module_path(&mut self, path: &ModulePath) {
        for (i, segment) in path.segments.iter().enumerate() {
            if i > 0 {
                self.write(".");
            }
            self.write(segment);
        }
    }

    fn format_item(&mut self, item: &Item) {
        match item {
            Item::Import(import) => self.format_import(import),
            Item::TypeDef(typedef) => self.format_typedef(typedef),
            Item::EnumDef(enumdef) => self.format_enumdef(enumdef),
            Item::FnDef(fndef) => self.format_fndef(fndef),
            Item::TraitDef(trait_def) => self.format_trait_def(trait_def),
            Item::ImplBlock(impl_block) => self.format_impl_block(impl_block),
            Item::EffectDef(effect_def) => self.format_effect_def(effect_def),
            Item::Test(test) => self.format_test(test),
            Item::Property(property) => self.format_property(property),
        }
    }

    fn format_import(&mut self, import: &ImportDecl) {
        self.write_indent();
        if import.public {
            self.write("public ");
        }
        self.write("import ");
        self.format_module_path(&import.path);

        match &import.kind {
            ImportKind::Module => {}
            ImportKind::Alias(alias) => {
                self.write(" as ");
                self.write(alias);
            }
            ImportKind::Items(items) => {
                self.write(".{");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(item);
                }
                self.write("}");
            }
        }
        self.newline();
    }

    fn format_typedef(&mut self, typedef: &TypeDef) {
        self.write_indent();
        self.write("type ");
        self.write(&typedef.name);
        self.format_type_params(&typedef.type_params);
        self.write(" = ");
        self.format_type_expr(&typedef.value);

        if let Some(invariant) = &typedef.invariant {
            self.newline();
            self.indent();
            self.write_indent();
            self.write("invariant ");
            self.format_expr(invariant);
            self.dedent();
        }

        self.newline();
    }

    fn format_enumdef(&mut self, enumdef: &EnumDef) {
        self.write_indent();
        self.write("enum ");
        self.write(&enumdef.name);
        self.format_type_params(&enumdef.type_params);
        self.write(" =");
        self.newline();

        self.indent();
        for variant in &enumdef.variants {
            self.flush_comments(variant.span.start);
            self.write_indent();
            self.write("| ");
            self.write(&variant.name);
            if !variant.fields.is_empty() {
                self.write("(");
                for (i, field) in variant.fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(&field.name);
                    self.write(": ");
                    self.format_type_expr(&field.ty);
                }
                self.write(")");
            }
            self.newline();
        }
        self.dedent();
    }

    fn format_fndef(&mut self, fndef: &FnDef) {
        self.write_indent();

        if fndef.visibility == Visibility::Public {
            self.write("public ");
        }

        self.write("fn ");
        self.write(&fndef.name);
        self.format_type_params(&fndef.type_params);
        self.write("(");

        for (i, param) in fndef.params.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            if let Some(ref pattern) = param.pattern {
                self.format_pattern(pattern);
            } else {
                self.write(&param.name);
            }
            self.write(": ");
            self.format_type_expr(&param.ty);
        }

        self.write(")");

        if let Some(ret) = &fndef.return_type {
            self.write(" -> ");
            self.format_type_expr(ret);
        }

        if !fndef.effects.is_empty() {
            self.newline();
            self.indent();
            self.write_indent();
            self.write("effects(");
            for (i, effect) in fndef.effects.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.write(effect);
            }
            self.write(")");
            self.dedent();
        }

        for req in &fndef.requires {
            self.newline();
            self.indent();
            self.write_indent();
            self.write("requires ");
            self.format_expr(req);
            self.dedent();
        }

        for ens in &fndef.ensures {
            self.newline();
            self.indent();
            self.write_indent();
            self.write("ensures ");
            self.format_expr(ens);
            self.dedent();
        }

        self.newline();
        self.format_block(&fndef.body);
        self.newline();
    }

    fn format_trait_def(&mut self, trait_def: &TraitDef) {
        self.write_indent();
        self.write("trait ");
        self.write(&trait_def.name);
        if !trait_def.type_params.is_empty() {
            self.write("[");
            self.write(&trait_def.type_params.join(", "));
            self.write("]");
        }
        self.write(" {");
        self.newline();
        self.indent_level += 1;
        for method in &trait_def.methods {
            self.flush_comments(method.span.start);
            self.write_indent();
            self.write("fn ");
            self.write(&method.name);
            self.write("(");
            for (i, param) in method.params.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.write(&param.name);
                self.write(": ");
                self.format_type_expr(&param.ty);
            }
            self.write(")");
            if let Some(ret) = &method.return_type {
                self.write(" -> ");
                self.format_type_expr(ret);
            }
            self.newline();
        }
        self.indent_level -= 1;
        self.write_indent();
        self.write("}");
        self.newline();
    }

    fn format_impl_block(&mut self, impl_block: &ImplBlock) {
        self.write_indent();
        self.write("impl ");
        self.write(&impl_block.trait_name);
        self.write(" for ");
        self.format_type_expr(&impl_block.target_type);
        self.write(" {");
        self.newline();
        self.indent_level += 1;
        for method in &impl_block.methods {
            self.flush_comments(method.span.start);
            self.format_fndef(method);
            self.newline();
        }
        self.indent_level -= 1;
        self.write_indent();
        self.write("}");
        self.newline();
    }

    fn format_effect_def(&mut self, effect_def: &EffectDecl) {
        self.write_indent();
        self.write("effect ");
        self.write(&effect_def.name);
        self.write(" {");
        self.newline();
        self.indent_level += 1;
        for op in &effect_def.operations {
            self.write_indent();
            self.write("fn ");
            self.write(&op.name);
            self.write("(");
            for (i, param) in op.params.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.write(&param.name);
                self.write(": ");
                self.format_type_expr(&param.ty);
            }
            self.write(")");
            if let Some(ret) = &op.return_type {
                self.write(" -> ");
                self.format_type_expr(ret);
            }
            self.newline();
        }
        self.indent_level -= 1;
        self.write_indent();
        self.write("}");
        self.newline();
    }

    fn format_test(&mut self, test: &TestBlock) {
        self.write_indent();
        self.write("test \"");
        self.write(&test.name);
        self.write("\"");

        if let Some(using) = &test.using {
            self.write(" ");
            self.format_using(using);
        }

        self.write(" ");
        self.format_block(&test.body);
        self.newline();
    }

    fn format_property(&mut self, property: &PropertyBlock) {
        self.write_indent();
        self.write("property \"");
        self.write(&property.name);
        self.write("\"");

        if let Some(using) = &property.using {
            self.write(" ");
            self.format_using(using);
        }

        self.write(" ");
        self.format_block(&property.body);
        self.newline();
    }

    fn format_using(&mut self, using: &UsingClause) {
        self.write("using effects(");
        for (i, binding) in using.bindings.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(&binding.effect);
            self.write(" = ");
            self.format_expr(&binding.value);
        }
        self.write(")");
    }

    fn format_type_params(&mut self, params: &[String]) {
        if !params.is_empty() {
            self.write("[");
            for (i, param) in params.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.write(param);
            }
            self.write("]");
        }
    }

    fn format_type_expr(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Named { name, args, .. } => {
                self.write(name);
                if !args.is_empty() {
                    self.write("[");
                    for (i, arg) in args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.format_type_expr(arg);
                    }
                    self.write("]");
                }
            }
            TypeExpr::Record { fields, .. } => {
                self.write("{ ");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(&field.name);
                    self.write(": ");
                    self.format_type_expr(&field.ty);
                }
                self.write(" }");
            }
            TypeExpr::Function {
                params,
                ret,
                effects,
                ..
            } => {
                self.write("(");
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_type_expr(param);
                }
                self.write(") -> ");
                self.format_type_expr(ret);
                if !effects.is_empty() {
                    self.write(" effects(");
                    for (i, effect) in effects.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.write(effect);
                    }
                    self.write(")");
                }
            }
            TypeExpr::Tuple { elements, .. } => {
                self.write("(");
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_type_expr(elem);
                }
                self.write(")");
            }
        }
    }

    fn format_block(&mut self, block: &Block) {
        self.write("{");
        if block.stmts.is_empty()
            && block.expr.is_none()
            && !self.has_comment_before(block.span.end)
        {
            self.write("}");
            return;
        }

        self.newline();
        self.indent();

        for stmt in &block.stmts {
            self.flush_comments(stmt_start(stmt));
            self.format_stmt(stmt);
        }

        if let Some(expr) = &block.expr {
            self.flush_comments(expr.span().start);
            self.write_indent();
            self.format_expr(expr);
            self.newline();
        }

        self.flush_comments(block.span.end);
        self.dedent();
        self.write_indent();
        self.write("}");
    }

    fn format_stmt(&mut self, stmt: &Stmt) {
        self.write_indent();
        match stmt {
            Stmt::Let {
                name,
                mutable,
                ty,
                value,
                ..
            } => {
                self.write("let ");
                if *mutable {
                    self.write("mut ");
                }
                self.write(name);
                if let Some(ty) = ty {
                    self.write(": ");
                    self.format_type_expr(ty);
                }
                self.write(" = ");
                self.format_expr(value);
            }
            Stmt::LetPattern {
                pattern, ty, value, ..
            } => {
                self.write("let ");
                self.format_pattern(pattern);
                if let Some(ty) = ty {
                    self.write(": ");
                    self.format_type_expr(ty);
                }
                self.write(" = ");
                self.format_expr(value);
            }
            Stmt::Assign { target, value, .. } => {
                self.format_expr(target);
                self.write(" = ");
                self.format_expr(value);
            }
            Stmt::Expr { expr, .. } => {
                self.format_expr(expr);
            }
            Stmt::Return { value, .. } => {
                self.write("return");
                if let Some(v) = value {
                    self.write(" ");
                    self.format_expr(v);
                }
            }
        }
        self.newline();
    }

    /// Format `expr` as an operand of a context that needs at least
    /// `min_prec`, wrapping it in parentheses when it binds more loosely.
    fn format_operand(&mut self, expr: &Expr, min_prec: u8) {
        if expr_prec(expr) < min_prec {
            self.write("(");
            self.format_expr(expr);
            self.write(")");
        } else {
            self.format_expr(expr);
        }
    }

    /// Like `format_operand`, for an operand with nothing printed after it
    /// inside the parent: forms that end with `}` need no parentheses there.
    fn format_right_operand(&mut self, expr: &Expr, min_prec: u8) {
        if ends_with_brace(expr) {
            self.format_expr(expr);
        } else {
            self.format_operand(expr, min_prec);
        }
    }

    fn format_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::IntLit { value, .. } => {
                self.write(&value.to_string());
            }
            Expr::FloatLit { value, .. } => {
                self.write(&format_float(*value));
            }
            Expr::BoolLit { value, .. } => {
                self.write(if *value { "true" } else { "false" });
            }
            Expr::TextLit { value, .. } => {
                self.write("\"");
                self.write(&escape_string(value));
                self.write("\"");
            }
            Expr::UnitLit { .. } => {
                self.write("()");
            }
            Expr::Ident { name, .. } => {
                self.write(name);
            }
            Expr::QualifiedIdent { module, name, .. } => {
                self.write(module);
                self.write(".");
                self.write(name);
            }
            Expr::Record { fields, .. } => {
                self.write("{ ");
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(name);
                    self.write(" = ");
                    self.format_expr(value);
                }
                self.write(" }");
            }
            Expr::FieldAccess { expr, field, .. } => {
                self.format_operand(expr, PREC_POSTFIX);
                self.write(".");
                self.write(field);
            }
            Expr::Binary {
                op, left, right, ..
            } => {
                let prec = binary_prec(op);
                // Left-associative: the left child may bind as loosely as
                // the parent, the right child must bind tighter.
                self.format_operand(left, prec);
                self.write(" ");
                self.write(op.as_str());
                self.write(" ");
                self.format_right_operand(right, prec + 1);
            }
            Expr::Unary { op, expr, .. } => {
                self.write(op.as_str());
                self.format_right_operand(expr, PREC_UNARY);
            }
            Expr::Call { func, args, .. } => {
                self.format_operand(func, PREC_POSTFIX);
                self.write("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_expr(arg);
                }
                self.write(")");
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                self.format_operand(receiver, PREC_POSTFIX);
                self.write(".");
                self.write(method);
                self.write("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_expr(arg);
                }
                self.write(")");
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                self.write("if ");
                self.format_expr(cond);
                self.write(" ");
                self.format_block(then_branch);
                if let Some(else_expr) = else_branch {
                    self.write(" else ");
                    match else_expr.as_ref() {
                        Expr::If { .. } => self.format_expr(else_expr),
                        Expr::Block { block, .. } => self.format_block(block),
                        // `if c then a else b` form: print as a block.
                        _ => {
                            self.write("{ ");
                            self.format_expr(else_expr);
                            self.write(" }");
                        }
                    }
                }
            }
            Expr::Match {
                expr, arms, span, ..
            } => {
                self.write("match ");
                self.format_expr(expr);
                self.write(" {");
                self.newline();
                self.indent();
                for arm in arms {
                    self.flush_comments(arm.span.start);
                    self.write_indent();
                    self.format_pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.write(" if ");
                        self.format_expr(guard);
                    }
                    self.write(" => ");
                    self.format_expr(&arm.body);
                    self.newline();
                }
                self.flush_comments(span.end);
                self.dedent();
                self.write_indent();
                self.write("}");
            }
            Expr::Block { block, .. } => {
                self.format_block(block);
            }
            Expr::Try { expr, .. } => {
                self.format_operand(expr, PREC_POSTFIX);
                self.write("?");
            }
            Expr::TryElse {
                expr, else_expr, ..
            } => {
                self.format_operand(expr, PREC_POSTFIX);
                self.write(" ?else ");
                self.format_expr(else_expr);
            }
            Expr::ListLit { elements, .. } => {
                self.write("[");
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_expr(elem);
                }
                self.write("]");
            }
            Expr::Lambda {
                params,
                return_type,
                body,
                ..
            } => {
                self.write("fn(");
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(&param.name);
                    if let Some(ty) = &param.ty {
                        self.write(": ");
                        self.format_type_expr(ty);
                    }
                }
                self.write(")");
                if let Some(ret) = return_type {
                    self.write(" -> ");
                    self.format_type_expr(ret);
                }
                self.write(" ");
                self.format_block(body);
            }
            Expr::ForIn {
                binding,
                pattern,
                iter,
                body,
                ..
            } => {
                self.write("for ");
                if let Some(pat) = pattern {
                    self.format_pattern(pat);
                } else {
                    self.write(binding);
                }
                self.write(" in ");
                self.format_expr(iter);
                self.write(" ");
                self.format_block(body);
            }
            Expr::While { cond, body, .. } => {
                self.write("while ");
                self.format_expr(cond);
                self.write(" ");
                self.format_block(body);
            }
            Expr::Break { .. } => {
                self.write("break");
            }
            Expr::Continue { .. } => {
                self.write("continue");
            }
            Expr::StringInterp {
                parts,
                multiline: true,
                ..
            } => self.format_multiline_interp(parts),
            Expr::StringInterp { parts, .. } => {
                self.write("\"");
                for part in parts {
                    match part {
                        StringPart::Literal(s) => self.write(&escape_string(s)),
                        StringPart::Expr(expr) => {
                            self.write("${");
                            self.format_expr(expr);
                            self.write("}");
                        }
                    }
                }
                self.write("\"");
            }
            Expr::TupleLit { elements, .. } => {
                self.write("(");
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_expr(elem);
                }
                self.write(")");
            }
            Expr::MapLit { entries, .. } => {
                self.write("Map.from([");
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write("(");
                    self.format_expr(k);
                    self.write(", ");
                    self.format_expr(v);
                    self.write(")");
                }
                self.write("])");
            }
            Expr::Range {
                start,
                end,
                inclusive,
                ..
            } => {
                self.format_operand(start, PREC_RANGE);
                if *inclusive {
                    self.write("..=");
                } else {
                    self.write("..");
                }
                self.format_right_operand(end, PREC_RANGE + 1);
            }
            Expr::IndexAccess { expr, index, .. } => {
                self.format_operand(expr, PREC_POSTFIX);
                self.write("[");
                self.format_expr(index);
                self.write("]");
            }
            Expr::Await { expr, .. } => {
                self.write("await ");
                self.format_right_operand(expr, PREC_UNARY);
            }
            Expr::Hole { .. } => {
                self.write("???");
            }
        }
    }

    fn format_pattern(&mut self, pattern: &Pattern) {
        match pattern {
            Pattern::Wildcard { .. } => {
                self.write("_");
            }
            Pattern::IntLit { value, .. } => {
                self.write(&value.to_string());
            }
            Pattern::FloatLit { value, .. } => {
                self.write(&format_float(*value));
            }
            Pattern::BoolLit { value, .. } => {
                self.write(if *value { "true" } else { "false" });
            }
            Pattern::TextLit { value, .. } => {
                self.write("\"");
                self.write(&escape_string(value));
                self.write("\"");
            }
            Pattern::Ident { name, .. } => {
                self.write(name);
            }
            Pattern::Variant { name, fields, .. } => {
                self.write(name);
                if !fields.is_empty() {
                    self.write("(");
                    for (i, p) in fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.format_pattern(p);
                    }
                    self.write(")");
                }
            }
            Pattern::Record { fields, .. } => {
                self.write("{ ");
                for (i, (name, pattern)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(name);
                    if !matches!(pattern, Pattern::Ident { name: n, .. } if n == name) {
                        self.write(" = ");
                        self.format_pattern(pattern);
                    }
                }
                self.write(" }");
            }
            Pattern::Tuple { elements, .. } => {
                self.write("(");
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.format_pattern(elem);
                }
                self.write(")");
            }
        }
    }

    // Helper methods

    /// Print an interpolated `"""` string as a `"""` block: content lines one
    /// level deeper than the closing `"""`, which the parser's dedent strips.
    fn format_multiline_interp(&mut self, parts: &[StringPart]) {
        let mut body = String::new();
        for part in parts {
            match part {
                StringPart::Literal(s) => body.push_str(&escape_multiline_string(s)),
                StringPart::Expr(expr) => {
                    let outer = std::mem::take(&mut self.output);
                    self.format_expr(expr);
                    let expr_text = std::mem::replace(&mut self.output, outer);
                    body.push_str("${");
                    body.push_str(&expr_text);
                    body.push('}');
                }
            }
        }
        let indent = self.config.indent.repeat(self.indent_level);
        let inner = format!("{}{}", indent, self.config.indent);
        self.write("\"\"\"\n");
        for line in body.split('\n') {
            if !line.is_empty() {
                self.write(&inner);
                self.write(line);
            }
            self.write("\n");
        }
        self.write(&indent);
        self.write("\"\"\"");
    }

    /// Is the next unprinted comment before byte offset `pos`?
    fn has_comment_before(&self, pos: usize) -> bool {
        self.comments
            .get(self.next_comment)
            .is_some_and(|c| c.start < pos)
    }

    /// Append trailing comments before `pos` to the end of the last line,
    /// one per line. Does nothing unless the output is at a line start after
    /// a non-blank line.
    fn flush_trailing_comments(&mut self, pos: usize) {
        while self.has_comment_before(pos) && self.comments[self.next_comment].trailing {
            let last_line_blank = self.output.is_empty() || self.output.ends_with("\n\n");
            if !self.output.ends_with('\n')
                || last_line_blank
                || self.trailing_at == Some(self.output.len())
            {
                return;
            }
            let text = self.comments[self.next_comment].text.clone();
            self.next_comment += 1;
            self.output.pop();
            self.output.push_str("  ");
            self.output.push_str(&text);
            self.output.push('\n');
            self.trailing_at = Some(self.output.len());
        }
    }

    /// Print every comment before `pos`: trailing ones at the end of the last
    /// line when possible, the rest on their own lines at the current indent.
    /// Only acts at a line start, so it never splits a line of code.
    fn flush_comments(&mut self, pos: usize) {
        self.flush_trailing_comments(pos);
        if !(self.output.is_empty() || self.output.ends_with('\n')) {
            return;
        }
        while self.has_comment_before(pos) {
            let text = self.comments[self.next_comment].text.clone();
            self.next_comment += 1;
            self.write_indent();
            self.write(&text);
            self.newline();
        }
    }

    fn write(&mut self, s: &str) {
        self.output.push_str(s);
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent_level {
            self.output.push_str(&self.config.indent);
        }
    }

    fn newline(&mut self) {
        self.output.push('\n');
    }

    fn indent(&mut self) {
        self.indent_level += 1;
    }

    fn dedent(&mut self) {
        self.indent_level = self.indent_level.saturating_sub(1);
    }
}

impl Default for Formatter {
    fn default() -> Self {
        Self::new()
    }
}

/// Byte offset where an item starts in the source.
fn item_start(item: &Item) -> usize {
    match item {
        Item::Import(i) => i.span.start,
        Item::TypeDef(i) => i.span.start,
        Item::EnumDef(i) => i.span.start,
        Item::FnDef(i) => i.span.start,
        Item::TraitDef(i) => i.span.start,
        Item::ImplBlock(i) => i.span.start,
        Item::EffectDef(i) => i.span.start,
        Item::Test(i) => i.span.start,
        Item::Property(i) => i.span.start,
    }
}

/// Byte offset where a statement starts in the source.
fn stmt_start(stmt: &Stmt) -> usize {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::LetPattern { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Return { span, .. } => span.start,
    }
}

fn escape_string(s: &str) -> String {
    let mut result = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // A literal `${` must not read back as an interpolation.
            '$' if chars.peek() == Some(&'{') => result.push_str("\\$"),
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c => result.push(c),
        }
    }
    result
}
/// Escape text for the body of a `"""` string: like [`escape_string`], but
/// newlines stay real newlines and a `"` is escaped only where it would be
/// the third `"` character in a row, so the body never contains `"""` (the
/// lexer ends a multiline string at the first `"""`, escaped or not).
fn escape_multiline_string(s: &str) -> String {
    let mut result = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if result.ends_with("\"\"") => result.push_str("\\\""),
            '$' if chars.peek() == Some(&'{') => result.push_str("\\$"),
            '\\' => result.push_str("\\\\"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c => result.push(c),
        }
    }
    result
}

#[cfg(test)]
mod tests;

/// Print a float literal so it reads back as a Float: `0.0`, not `0`.
/// (`format!("{}", 0.0_f64)` yields `"0"`, which the lexer reads as an Int
/// and the type checker then rejects in Float contexts.)
fn format_float(value: f64) -> String {
    let s = format!("{}", value);
    if value.is_finite() && !s.contains('.') && !s.contains('e') && !s.contains("inf") {
        format!("{}.0", s)
    } else {
        s
    }
}

// Expression precedence, matching `Parser::parse_binary_expr`: pipe 0,
// range 1, `or` 2, `and` 3, equality 4, comparison 5, additive 6,
// multiplicative 7; then prefix operators and postfix forms.
const PREC_OPEN: u8 = 0;
const PREC_RANGE: u8 = 1;
const PREC_UNARY: u8 = 8;
const PREC_POSTFIX: u8 = 9;
const PREC_ATOM: u8 = 10;

fn binary_prec(op: &BinaryOp) -> u8 {
    match op {
        BinaryOp::Pipe => 0,
        BinaryOp::Or => 2,
        BinaryOp::And => 3,
        BinaryOp::Eq | BinaryOp::Ne => 4,
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => 5,
        BinaryOp::Add | BinaryOp::Sub => 6,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => 7,
    }
}

/// How tightly an expression binds when printed without parentheses.
/// Brace-delimited and open-ended forms (`if`, `match`, lambdas, blocks,
/// loops, `x ?else y`) count as loosest, so they are parenthesised whenever
/// they are an operand or a postfix receiver.
fn expr_prec(expr: &Expr) -> u8 {
    match expr {
        Expr::Binary { op, .. } => binary_prec(op),
        Expr::Range { .. } => PREC_RANGE,
        Expr::Unary { .. } | Expr::Await { .. } => PREC_UNARY,
        Expr::Call { .. }
        | Expr::MethodCall { .. }
        | Expr::FieldAccess { .. }
        | Expr::IndexAccess { .. }
        | Expr::Try { .. } => PREC_POSTFIX,
        Expr::If { .. }
        | Expr::Match { .. }
        | Expr::Block { .. }
        | Expr::Lambda { .. }
        | Expr::ForIn { .. }
        | Expr::While { .. }
        | Expr::TryElse { .. } => PREC_OPEN,
        _ => PREC_ATOM,
    }
}

/// Forms that end with a closing brace, so nothing after them can be parsed
/// as part of them.
fn ends_with_brace(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::If { .. }
            | Expr::Match { .. }
            | Expr::Block { .. }
            | Expr::Lambda { .. }
            | Expr::ForIn { .. }
            | Expr::While { .. }
    )
}
