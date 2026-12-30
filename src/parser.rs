use crate::Token;

#[derive(Debug)]
pub struct Function {
    pub line: usize,
    pub name: String,
    /// Written `export fn`: a host may call it (main is always callable; see codegen).
    pub exported: bool,
    pub params: Vec<Param>,
    pub return_type: Option<String>,
    pub uses: Vec<String>,
    pub body: Vec<Stmt>,
}

/// `record Name:` and one `field: Type` per indented line.
#[derive(Debug)]
pub struct Record {
    pub line: usize,
    pub name: String,
    pub fields: Vec<Param>,
}

#[derive(Debug)]
pub struct Param {
    pub name: String,
    pub ty: String,
}

#[derive(Debug)]
pub struct Stmt {
    pub line: usize,
    pub kind: StmtKind,
}

#[derive(Debug)]
pub enum StmtKind {
    Let { name: String, ty: Option<String>, value: Expr },
    Return(Expr),
    If { cond: Expr, then_body: Vec<Stmt>, else_body: Vec<Stmt> },
    /// A call on its own line, like `print(t)`; any value it returns is dropped.
    Expr(Expr),
    /// `match value:` with an `ok(ok_name):` arm, then an `err(err_name):` arm.
    Match { value: Expr, ok_name: String, ok_body: Vec<Stmt>, err_name: String, err_body: Vec<Stmt> },
    /// `for var in range(start, end):`, counting up from start while below end.
    For { var: String, start: Expr, end: Expr, body: Vec<Stmt> },
    /// `name = value`, for a name made earlier with `let`.
    Assign { name: String, value: Expr },
    /// `break`: leave the innermost `for` loop now.
    Break,
}

#[derive(Debug)]
pub enum Expr {
    Int(i64),
    Bool(bool),
    Str(String),
    Var(String),
    Binary { op: char, left: Box<Expr>, right: Box<Expr> },
    Call { name: String, args: Vec<Expr> },
    Compare { op: String, left: Box<Expr>, right: Box<Expr> },
    /// `left and right`, `left or right`: right is computed only when left doesn't settle it.
    Logic { op: &'static str, left: Box<Expr>, right: Box<Expr> },
    Not(Box<Expr>),
    /// `[a, b, c]`
    List(Vec<Expr>),
    /// `list[index]`
    Index { list: Box<Expr>, index: Box<Expr> },
    /// `value.field`
    Field { value: Box<Expr>, field: String },
}

pub struct Parser {
    tokens: Vec<Token>,
    lines: Vec<usize>,
    pos: usize,
    /// How deep the blocks and expressions being parsed are nested; see `deeper`.
    depth: usize,
    /// How tall the tree of the expression parsed last is. A chain like `a + b + c` grows its tree
    /// upwards without nesting the parser, so `depth` alone would miss it; see `join`.
    height: usize,
}

/// Later stages walk the tree recursively, so the parser caps its depth: past this a program
/// is an error instead of a stack overflow that would abort the whole process.
const MAX_DEPTH: usize = 200;

/// Compiling a function takes memory and time that grow faster than its length, so one function
/// can be this long: some thousands of lines, at up to about 200 MiB to compile.
const MAX_FUNCTION_TOKENS: usize = 20_000;

impl Parser {
    pub fn new(tokens: Vec<(Token, usize)>) -> Self {
        let (tokens, lines) = tokens.into_iter().unzip();
        Parser { tokens, lines, pos: 0, depth: 0, height: 0 }
    }

    /// The line of the current token (the last line at end of file).
    fn line(&self) -> usize {
        self.lines.get(self.pos).or(self.lines.last()).copied().unwrap_or(1)
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(format!("nested more than {} deep", MAX_DEPTH));
        }
        Ok(())
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn expect(&mut self, wanted: Token) -> Result<(), String> {
        if self.peek() == Some(&wanted) {
            self.pos += 1;
            Ok(())
        } else {
            Err(match (&wanted, self.peek()) {
                (Token::Symbol(':'), Some(Token::Newline)) => "expected ':' at the end of the line: a line that opens a block ends with ':'".to_string(),
                _ => format!("expected {}, found {}", describe(Some(&wanted)), describe(self.peek())),
            })
        }
    }

    fn expect_ident(&mut self) -> Result<String, String> {
        if let Some(Token::Ident(name)) = self.peek() {
            let name = name.clone();
            self.pos += 1;
            return Ok(name);
        }
        Err(format!("expected a name, found {}", describe(self.peek())))
    }

    /// A type name, or `Result(Inner)` / `List(Inner)`, kept as text like `Result(List(Int))`.
    /// Which types may go inside which is the type checker's call.
    fn parse_type(&mut self) -> Result<String, String> {
        let name = self.expect_ident()?;
        if name != "Result" && name != "List" {
            return Ok(name);
        }
        self.expect(Token::Symbol('('))?;
        self.deeper()?;
        let inner = self.parse_type()?;
        self.depth -= 1;
        self.expect(Token::Symbol(')'))?;
        Ok(format!("{}({})", name, inner))
    }

    pub fn parse_function(&mut self) -> Result<Function, String> {
        let line = self.line();
        let start = self.pos;
        self.expect(Token::Keyword("fn".to_string()))?;
        let name = self.expect_ident()?;

        self.expect(Token::Symbol('('))?;
        let mut params = Vec::new();
        if self.peek() != Some(&Token::Symbol(')')) {
            loop {
                let param_name = self.expect_ident()?;
                self.expect(Token::Symbol(':'))?;
                let ty = self.parse_type()?;
                params.push(Param { name: param_name, ty });
                if self.peek() == Some(&Token::Symbol(',')) {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        self.expect(Token::Symbol(')'))?;

        let return_type = if self.peek() == Some(&Token::Arrow) {
            self.pos += 1;
            Some(self.parse_type()?)
        } else {
            None
        };

        let mut uses = Vec::new();
        if self.peek() == Some(&Token::Keyword("uses".to_string())) {
            self.pos += 1;
            loop {
                uses.push(self.expect_ident()?);
                if self.peek() == Some(&Token::Symbol(',')) {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        let body = self.parse_block()?;
        if self.pos - start > MAX_FUNCTION_TOKENS {
            return Err(format!("function '{name}' is too long: {} words and symbols, and the limit is {MAX_FUNCTION_TOKENS} (split it up)", self.pos - start));
        }

        Ok(Function { line, name, exported: false, params, return_type, uses, body })
    }

    fn skip_newlines(&mut self) {
        while self.peek() == Some(&Token::Newline) {
            self.pos += 1;
        }
    }

    pub fn parse_program(&mut self) -> Result<(Vec<Function>, Vec<Record>), String> {
        let mut functions = Vec::new();
        let mut records = Vec::new();
        loop {
            self.skip_newlines();
            if self.peek().is_none() {
                break;
            }
            if self.peek() == Some(&Token::Keyword("record".to_string())) {
                records.push(self.parse_record().map_err(|e| format!("line {}: {}", self.line(), e))?);
                continue;
            }
            let exported = self.peek() == Some(&Token::Keyword("export".to_string()));
            if exported {
                self.pos += 1;
                if self.peek() != Some(&Token::Keyword("fn".to_string())) {
                    return Err(format!("line {}: only a function can be exported: write 'export fn name(...)'", self.line()));
                }
            }
            let mut function = self.parse_function().map_err(|e| format!("line {}: {}", self.line(), e))?;
            function.exported = exported;
            functions.push(function);
        }
        if functions.is_empty() {
            return Err("no functions found".to_string());
        }
        Ok((functions, records))
    }

    fn parse_record(&mut self) -> Result<Record, String> {
        let line = self.line();
        self.pos += 1;
        let name = self.expect_ident()?;
        self.expect(Token::Symbol(':'))?;
        self.expect(Token::Newline)?;
        self.expect(Token::Indent)?;
        let mut fields = Vec::new();
        while self.peek() != Some(&Token::Dedent) {
            let field = self.expect_ident()?;
            self.expect(Token::Symbol(':'))?;
            let ty = self.parse_type()?;
            self.expect(Token::Newline)?;
            fields.push(Param { name: field, ty });
        }
        self.pos += 1;
        Ok(Record { line, name, fields })
    }

    // `: Newline Indent stmt* Dedent`
    fn parse_block(&mut self) -> Result<Vec<Stmt>, String> {
        self.deeper()?;
        self.expect(Token::Symbol(':'))?;
        self.expect(Token::Newline)?;
        self.expect(Token::Indent)?;
        let mut body = Vec::new();
        loop {
            if self.peek() == Some(&Token::Dedent) {
                self.pos += 1;
                self.depth -= 1;
                return Ok(body);
            }
            if self.peek().is_none() {
                return Err("unexpected end of file inside a block".to_string());
            }
            body.push(self.parse_stmt()?);
        }
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        let line = self.line();
        let kind = self.parse_stmt_kind()?;
        Ok(Stmt { line, kind })
    }

    fn parse_stmt_kind(&mut self) -> Result<StmtKind, String> {
        if self.peek() == Some(&Token::Keyword("if".to_string())) {
            self.pos += 1;
            let cond = self.parse_expr()?;
            let then_body = self.parse_block()?;
            let else_body = if self.peek() == Some(&Token::Keyword("else".to_string())) {
                self.pos += 1;
                if self.peek() == Some(&Token::Keyword("if".to_string())) {
                    // `else if` is an else block holding just that if, and nests like one.
                    self.deeper()?;
                    let stmt = self.parse_stmt()?;
                    self.depth -= 1;
                    vec![stmt]
                } else {
                    self.parse_block()?
                }
            } else {
                Vec::new()
            };
            return Ok(StmtKind::If { cond, then_body, else_body });
        }
        if self.peek() == Some(&Token::Keyword("match".to_string())) {
            self.pos += 1;
            let value = self.parse_expr()?;
            self.expect(Token::Symbol(':'))?;
            self.expect(Token::Newline)?;
            self.expect(Token::Indent)?;
            let (ok_name, ok_body) = self.parse_arm("ok")?;
            let (err_name, err_body) = self.parse_arm("err")?;
            self.expect(Token::Dedent)?;
            return Ok(StmtKind::Match { value, ok_name, ok_body, err_name, err_body });
        }
        if self.peek() == Some(&Token::Keyword("for".to_string())) {
            self.pos += 1;
            let var = self.expect_ident()?;
            self.expect(Token::Keyword("in".to_string()))?;
            // Only `range(start, end)`: no `while`, so every loop has a count the compiler can see;
            // `break` ends one early.
            if self.peek() != Some(&Token::Ident("range".to_string())) {
                return Err(format!("for needs range(start, end), found {}", describe(self.peek())));
            }
            self.pos += 1;
            self.expect(Token::Symbol('('))?;
            let start = self.parse_expr()?;
            self.expect(Token::Symbol(','))?;
            let end = self.parse_expr()?;
            self.expect(Token::Symbol(')'))?;
            let body = self.parse_block()?;
            return Ok(StmtKind::For { var, start, end, body });
        }
        self.parse_line_stmt()
    }

    /// A statement that fits on one line. Kept out of `parse_stmt_kind`, which recurses once per
    /// nested block, so that function's stack frame stays small enough for `MAX_DEPTH` blocks.
    #[inline(never)]
    fn parse_line_stmt(&mut self) -> Result<StmtKind, String> {
        if self.peek() == Some(&Token::Keyword("let".to_string())) {
            self.pos += 1;
            let name = self.expect_ident()?;
            let ty = if self.peek() == Some(&Token::Symbol(':')) {
                self.pos += 1;
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect(Token::Symbol('='))?;
            let value = self.parse_expr()?;
            self.expect(Token::Newline)?;
            return Ok(StmtKind::Let { name, ty, value });
        }
        if self.peek() == Some(&Token::Keyword("break".to_string())) {
            self.pos += 1;
            self.expect(Token::Newline)?;
            return Ok(StmtKind::Break);
        }
        // `name =` starts an assignment; `==` is a Compare token, so it can't be mistaken for one.
        if let (Some(Token::Ident(name)), Some(Token::Symbol('='))) = (self.peek(), self.tokens.get(self.pos + 1)) {
            let name = name.clone();
            self.pos += 2;
            let value = self.parse_expr()?;
            self.expect(Token::Newline)?;
            return Ok(StmtKind::Assign { name, value });
        }
        if self.peek() == Some(&Token::Ident("elif".to_string())) {
            return Err("there is no elif: write 'else if'".to_string());
        }
        if self.peek() == Some(&Token::Keyword("return".to_string())) {
            self.pos += 1;
            let value = self.parse_expr()?;
            self.expect(Token::Newline)?;
            return Ok(StmtKind::Return(value));
        }
        let value = self.parse_expr()?;
        self.expect(Token::Newline)?;
        Ok(StmtKind::Expr(value))
    }

    // `ok(name):` or `err(name):` and its block.
    fn parse_arm(&mut self, word: &str) -> Result<(String, Vec<Stmt>), String> {
        if self.peek() != Some(&Token::Ident(word.to_string())) {
            return Err(format!(
                "match needs an {}(name) arm here (ok first, then err), found {}",
                word,
                describe(self.peek())
            ));
        }
        self.pos += 1;
        self.expect(Token::Symbol('('))?;
        let name = self.expect_ident()?;
        self.expect(Token::Symbol(')'))?;
        Ok((name, self.parse_block()?))
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.deeper()?;
        let expr = self.parse_binary(OR)?;
        self.depth -= 1;
        Ok(expr)
    }

    /// Counts a tree node over subtrees of these heights; see `height`.
    fn join(&mut self, left: usize, right: usize) -> Result<(), String> {
        self.height = left.max(right) + 1;
        if self.depth + self.height > MAX_DEPTH {
            return Err(format!("nested more than {} deep", MAX_DEPTH));
        }
        Ok(())
    }

    /// Operators binding at least as tightly as `min`, grouped from the left. One loop for every
    /// level, not a function each, so nested brackets take little stack (see `MAX_DEPTH`).
    fn parse_binary(&mut self, min: u8) -> Result<Expr, String> {
        let mut left = self.parse_prefix(min)?;
        let mut max = TERM;
        loop {
            let level = self.peek().map_or(0, level);
            if level < min || level > max || level == 0 {
                return Ok(left);
            }
            if level == COMPARE {
                max = COMPARE - 1; // comparisons do not chain
            }
            let at = self.pos;
            self.pos += 1;
            let height = self.height;
            let right = self.parse_binary(level + 1)?;
            self.join(height, self.height)?;
            left = binary(&self.tokens[at], left, right);
        }
    }

    /// `not` (which takes a whole comparison) and unary `-`, or just a value.
    fn parse_prefix(&mut self, min: u8) -> Result<Expr, String> {
        let not = min <= NOT && matches!(self.peek(), Some(Token::Keyword(k)) if k == "not");
        if !not && self.peek() != Some(&Token::Symbol('-')) {
            return self.parse_atom();
        }
        self.pos += 1;
        self.deeper()?;
        let value = self.parse_binary(if not { NOT } else { UNARY })?;
        self.depth -= 1;
        self.join(self.height, 0)?;
        Ok(match value {
            value if not => Expr::Not(Box::new(value)),
            // No literal is the minimum Int, so this can't overflow.
            Expr::Int(n) => Expr::Int(-n),
            // `0 - value`, so negating the minimum Int overflows like any other `-`.
            value => Expr::Binary { op: '-', left: Box::new(Expr::Int(0)), right: Box::new(value) },
        })
    }

    // A value, then any number of `[index]` and `.field` after it.
    fn parse_atom(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_primary()?;
        loop {
            let symbol = match self.peek() {
                Some(Token::Symbol(c)) if *c == '[' || *c == '.' => *c,
                _ => return Ok(expr),
            };
            let height = self.height;
            self.pos += 1;
            if symbol == '.' {
                let field = self.expect_ident()?;
                self.join(height, 0)?;
                expr = Expr::Field { value: Box::new(expr), field };
                continue;
            }
            let index = self.parse_expr()?;
            self.expect(Token::Symbol(']'))?;
            self.join(height, self.height)?;
            expr = Expr::Index { list: Box::new(expr), index: Box::new(index) };
        }
    }

    /// Expressions separated by commas, up to and including `close`: a list's items or a call's arguments.
    fn parse_items(&mut self, close: char) -> Result<Vec<Expr>, String> {
        let mut items = Vec::new();
        let mut tallest = 0;
        if self.peek() != Some(&Token::Symbol(close)) {
            loop {
                items.push(self.parse_expr()?);
                tallest = tallest.max(self.height);
                if self.peek() != Some(&Token::Symbol(',')) {
                    break;
                }
                self.pos += 1;
            }
        }
        self.expect(Token::Symbol(close))?;
        self.join(tallest, 0)?;
        Ok(items)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        self.height = 1;
        match self.peek() {
            Some(Token::Symbol('[')) => {
                self.pos += 1;
                Ok(Expr::List(self.parse_items(']')?))
            }
            // Brackets only group: the tree already says what they said.
            Some(Token::Symbol('(')) => {
                self.pos += 1;
                let expr = self.parse_expr()?;
                self.expect(Token::Symbol(')'))?;
                Ok(expr)
            }
            Some(Token::Int(n)) => {
                let n = *n;
                self.pos += 1;
                Ok(Expr::Int(n))
            }
            Some(Token::Str(text)) => {
                let text = text.clone();
                self.pos += 1;
                Ok(Expr::Str(text))
            }
            Some(Token::Keyword(word)) if word == "true" || word == "false" => {
                let value = word == "true";
                self.pos += 1;
                Ok(Expr::Bool(value))
            }
            Some(Token::Ident(name)) => {
                let name = name.clone();
                self.pos += 1;
                if self.peek() == Some(&Token::Symbol('(')) {
                    self.pos += 1;
                    Ok(Expr::Call { name, args: self.parse_items(')')? })
                } else {
                    Ok(Expr::Var(name))
                }
            }
            other => Err(format!("expected a value, found {}", describe(other))),
        }
    }
}

// How tightly operators bind, loosest first. `not` and unary `-` are read by `parse_prefix`.
const OR: u8 = 1;
const AND: u8 = 2;
const NOT: u8 = 3;
const COMPARE: u8 = 4;
const SUM: u8 = 5;
const TERM: u8 = 6;
const UNARY: u8 = 7;

/// How tightly an operator between two values binds; 0 for any other token.
fn level(token: &Token) -> u8 {
    match token {
        Token::Keyword(word) if word == "or" => OR,
        Token::Keyword(word) if word == "and" => AND,
        Token::Compare(_) => COMPARE,
        Token::Symbol('+' | '-') => SUM,
        Token::Symbol('*' | '/' | '%') => TERM,
        _ => 0,
    }
}

/// The tree for `left op right`, where `op` is a token `level` knows.
fn binary(op: &Token, left: Expr, right: Expr) -> Expr {
    let (left, right) = (Box::new(left), Box::new(right));
    match op {
        Token::Compare(op) => Expr::Compare { op: op.clone(), left, right },
        Token::Symbol(op) => Expr::Binary { op: *op, left, right },
        op => Expr::Logic { op: if level(op) == OR { "or" } else { "and" }, left, right },
    }
}

/// A token as the programmer wrote it, for error messages.
fn describe(token: Option<&Token>) -> String {
    match token {
        None => "the end of the file".to_string(),
        Some(Token::Keyword(s) | Token::Ident(s) | Token::Compare(s)) => format!("'{}'", s),
        Some(Token::Int(n)) => n.to_string(),
        Some(Token::Str(s)) => format!("{:?}", s),
        Some(Token::Symbol(c)) => format!("'{}'", c),
        Some(Token::Arrow) => "'->'".to_string(),
        Some(Token::Newline) => "the end of the line".to_string(),
        Some(Token::Indent) => "an indented block".to_string(),
        Some(Token::Dedent) => "the end of the block".to_string(),
    }
}
