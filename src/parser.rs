use crate::Token;

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Option<String>,
    pub uses: Vec<String>,
    pub body: Vec<Stmt>,
}

#[derive(Debug)]
pub struct Param {
    pub name: String,
    pub ty: String,
}

#[derive(Debug)]
pub enum Stmt {
    Let { name: String, ty: Option<String>, value: Expr },
    Return(Expr),
}

#[derive(Debug)]
pub enum Expr {
    Int(i64),
    Var(String),
    Binary { op: char, left: Box<Expr>, right: Box<Expr> },
    Call { name: String, args: Vec<Expr> },
}

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Parser { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn expect(&mut self, wanted: Token) -> Result<(), String> {
        if self.peek() == Some(&wanted) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected {:?}, found {:?}", wanted, self.peek()))
        }
    }

    fn expect_ident(&mut self) -> Result<String, String> {
        if let Some(Token::Ident(name)) = self.peek() {
            let name = name.clone();
            self.pos += 1;
            return Ok(name);
        }
        Err(format!("expected a name, found {:?}", self.peek()))
    }

    pub fn parse_function(&mut self) -> Result<Function, String> {
        self.expect(Token::Keyword("fn".to_string()))?;
        let name = self.expect_ident()?;

        self.expect(Token::Symbol('('))?;
        let mut params = Vec::new();
        if self.peek() != Some(&Token::Symbol(')')) {
            loop {
                let param_name = self.expect_ident()?;
                self.expect(Token::Symbol(':'))?;
                let ty = self.expect_ident()?;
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
            Some(self.expect_ident()?)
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

        self.expect(Token::Symbol(':'))?;
        self.expect(Token::Newline)?;
        self.expect(Token::Indent)?;

        let mut body = Vec::new();
        loop {
            if self.peek() == Some(&Token::Dedent) {
                self.pos += 1;
                break;
            }
            if self.peek().is_none() {
                return Err("unexpected end of file inside function body".to_string());
            }
            body.push(self.parse_stmt()?);
            self.expect(Token::Newline)?;
        }

        Ok(Function { name, params, return_type, uses, body })
    }

        fn skip_newlines(&mut self) {
        while self.peek() == Some(&Token::Newline) {
            self.pos += 1;
        }
    }

    pub fn parse_program(&mut self) -> Result<Vec<Function>, String> {
        let mut functions = Vec::new();
        loop {
            self.skip_newlines();
            if self.peek().is_none() {
                break;
            }
            functions.push(self.parse_function()?);
        }
        if functions.is_empty() {
            return Err("no functions found".to_string());
        }
        Ok(functions)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        if self.peek() == Some(&Token::Keyword("let".to_string())) {
            self.pos += 1;
            let name = self.expect_ident()?;
            let ty = if self.peek() == Some(&Token::Symbol(':')) {
                self.pos += 1;
                Some(self.expect_ident()?)
            } else {
                None
            };
            self.expect(Token::Symbol('='))?;
            return Ok(Stmt::Let { name, ty, value: self.parse_expr()? });
        }
        self.expect(Token::Keyword("return".to_string()))?;
        Ok(Stmt::Return(self.parse_expr()?))
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_term()?;
        loop {
            let op = match self.peek() {
                Some(Token::Symbol(c)) if *c == '+' || *c == '-' => *c,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_term()?;
            left = Expr::Binary { op, left: Box::new(left), right: Box::new(right) };
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_atom()?;
        loop {
            let op = match self.peek() {
                Some(Token::Symbol(c)) if *c == '*' || *c == '/' => *c,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_atom()?;
            left = Expr::Binary { op, left: Box::new(left), right: Box::new(right) };
        }
        Ok(left)
    }

    fn parse_atom(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(Token::Int(n)) => {
                let n = *n;
                self.pos += 1;
                Ok(Expr::Int(n))
            }
            Some(Token::Ident(name)) => {
                let name = name.clone();
                self.pos += 1;
                if self.peek() == Some(&Token::Symbol('(')) {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Token::Symbol(')')) {
                        loop {
                            args.push(self.parse_expr()?);
                            if self.peek() == Some(&Token::Symbol(',')) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(Token::Symbol(')'))?;
                    Ok(Expr::Call { name, args })
                } else {
                    Ok(Expr::Var(name))
                }
            }
            other => Err(format!("expected a value, found {:?}", other)),
        }
    }
}