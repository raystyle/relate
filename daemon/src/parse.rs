use crate::error::RelateError;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct PathPat {
    pub nodes: Vec<NodePat>,
    pub rels: Vec<RelPat>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NodePat {
    pub var: Option<String>,
    pub labels: Vec<String>,
    pub props: BTreeMap<String, Scalar>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelPat {
    pub var: Option<String>,
    pub ty: Option<String>,
    pub incoming: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pred {
    pub var: String,
    pub key: String,
    pub value: Scalar,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RetItem {
    Var(String),
    Prop { var: String, key: String },
    Count(String),
}

impl RetItem {
    pub fn is_aggregate(&self) -> bool {
        matches!(self, Self::Count(_))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Statement {
    Create(PathPat),
    Match {
        path: PathPat,
        wheres: Vec<Pred>,
        ret: Vec<RetItem>,
    },
}

impl Statement {
    pub fn is_write(&self) -> bool {
        matches!(self, Self::Create(_))
    }
}

pub fn parse_script(input: &str) -> Result<Vec<Statement>, RelateError> {
    let parts = split_statements(input);
    if parts.is_empty() {
        return Err(RelateError::new("empty query"));
    }
    parts.iter().map(|part| parse_one(part)).collect()
}

pub fn is_write(input: &str) -> bool {
    match parse_script(input) {
        Ok(statements) => statements.iter().any(Statement::is_write),
        Err(_) => keyword_suggests_write(input),
    }
}

fn parse_one(input: &str) -> Result<Statement, RelateError> {
    let tokens = tokenize(input)?;
    let mut parser = Parser { tokens, index: 0 };
    let statement = parser.parse_statement()?;
    if parser.index != parser.tokens.len() {
        return Err(RelateError::new("unexpected token after statement"));
    }
    Ok(statement)
}

struct Parser {
    tokens: Vec<Tok>,
    index: usize,
}

impl Parser {
    fn parse_statement(&mut self) -> Result<Statement, RelateError> {
        let keyword = self.expect_ident()?.to_ascii_uppercase();
        match keyword.as_str() {
            "CREATE" => Ok(Statement::Create(self.parse_path()?)),
            "MATCH" => {
                let path = self.parse_path()?;
                let mut wheres = Vec::new();
                if self.peek_keyword("WHERE") {
                    self.bump();
                    wheres = self.parse_wheres()?;
                }
                self.expect_keyword("RETURN")?;
                let ret = self.parse_return()?;
                Ok(Statement::Match { path, wheres, ret })
            }
            other => Err(RelateError::new(format!("unsupported clause {other}"))),
        }
    }

    fn parse_path(&mut self) -> Result<PathPat, RelateError> {
        let mut nodes = vec![self.parse_node()?];
        let mut rels = Vec::new();
        while self.peek_kind(TokKind::Dash) || self.peek_kind(TokKind::LeftArrow) {
            rels.push(self.parse_rel()?);
            nodes.push(self.parse_node()?);
        }
        Ok(PathPat { nodes, rels })
    }

    fn parse_node(&mut self) -> Result<NodePat, RelateError> {
        self.expect_kind(TokKind::LParen)?;
        let mut var = None;
        if matches!(self.peek(), Some(Tok::Ident(_))) {
            var = Some(self.expect_ident()?);
        }
        let mut labels = Vec::new();
        while self.peek_kind(TokKind::Colon) {
            self.bump();
            labels.push(self.expect_ident()?);
        }
        let mut props = BTreeMap::new();
        if self.peek_kind(TokKind::LBrace) {
            props = self.parse_props()?;
        }
        self.expect_kind(TokKind::RParen)?;
        Ok(NodePat { var, labels, props })
    }

    fn parse_rel(&mut self) -> Result<RelPat, RelateError> {
        let incoming = if self.peek_kind(TokKind::LeftArrow) {
            self.bump();
            true
        } else {
            self.expect_kind(TokKind::Dash)?;
            false
        };
        self.expect_kind(TokKind::LBrack)?;
        let mut var = None;
        let mut ty = None;
        if matches!(self.peek(), Some(Tok::Ident(_))) {
            var = Some(self.expect_ident()?);
        }
        if self.peek_kind(TokKind::Colon) {
            self.bump();
            ty = Some(self.expect_ident()?);
        }
        self.expect_kind(TokKind::RBrack)?;
        if incoming {
            self.expect_kind(TokKind::Dash)?;
        } else {
            self.expect_kind(TokKind::Arrow)?;
        }
        Ok(RelPat { var, ty, incoming })
    }

    fn parse_props(&mut self) -> Result<BTreeMap<String, Scalar>, RelateError> {
        self.expect_kind(TokKind::LBrace)?;
        let mut props = BTreeMap::new();
        if !self.peek_kind(TokKind::RBrace) {
            loop {
                let key = self.expect_ident()?;
                self.expect_kind(TokKind::Colon)?;
                props.insert(key, self.parse_scalar()?);
                if self.peek_kind(TokKind::Comma) {
                    self.bump();
                    continue;
                }
                break;
            }
        }
        self.expect_kind(TokKind::RBrace)?;
        Ok(props)
    }

    fn parse_wheres(&mut self) -> Result<Vec<Pred>, RelateError> {
        let mut preds = vec![self.parse_pred()?];
        while self.peek_keyword("AND") {
            self.bump();
            preds.push(self.parse_pred()?);
        }
        Ok(preds)
    }

    fn parse_pred(&mut self) -> Result<Pred, RelateError> {
        let var = self.expect_ident()?;
        self.expect_kind(TokKind::Dot)?;
        let key = self.expect_ident()?;
        self.expect_kind(TokKind::Eq)?;
        Ok(Pred {
            var,
            key,
            value: self.parse_scalar()?,
        })
    }

    fn parse_return(&mut self) -> Result<Vec<RetItem>, RelateError> {
        let mut items = vec![self.parse_ret_item()?];
        while self.peek_kind(TokKind::Comma) {
            self.bump();
            items.push(self.parse_ret_item()?);
        }
        let aggregates = items.iter().filter(|item| item.is_aggregate()).count();
        if aggregates != 0 && aggregates != items.len() {
            return Err(RelateError::new(
                "cannot mix aggregate and non-aggregate return items",
            ));
        }
        Ok(items)
    }

    fn parse_ret_item(&mut self) -> Result<RetItem, RelateError> {
        let name = self.expect_ident()?;
        if name.eq_ignore_ascii_case("count") {
            self.expect_kind(TokKind::LParen)?;
            let var = self.expect_ident()?;
            self.expect_kind(TokKind::RParen)?;
            return Ok(RetItem::Count(var));
        }
        if self.peek_kind(TokKind::Dot) {
            self.bump();
            return Ok(RetItem::Prop {
                var: name,
                key: self.expect_ident()?,
            });
        }
        Ok(RetItem::Var(name))
    }

    fn parse_scalar(&mut self) -> Result<Scalar, RelateError> {
        let Some(token) = self.bump() else {
            return Err(RelateError::new("expected a value"));
        };
        match token {
            Tok::Str(value) => Ok(Scalar::Str(value)),
            Tok::Int(value) => Ok(Scalar::Int(value)),
            Tok::Float(value) => Ok(Scalar::Float(value)),
            Tok::Ident(value) if value.eq_ignore_ascii_case("true") => Ok(Scalar::Bool(true)),
            Tok::Ident(value) if value.eq_ignore_ascii_case("false") => Ok(Scalar::Bool(false)),
            Tok::Ident(value) if value.eq_ignore_ascii_case("null") => Ok(Scalar::Null),
            _ => Err(RelateError::new("expected a value")),
        }
    }

    fn expect_keyword(&mut self, keyword: &str) -> Result<(), RelateError> {
        if self.peek_keyword(keyword) {
            self.bump();
            return Ok(());
        }
        Err(RelateError::new(format!("expected {keyword}")))
    }

    fn peek_keyword(&self, keyword: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(value)) if value.eq_ignore_ascii_case(keyword))
    }

    fn expect_ident(&mut self) -> Result<String, RelateError> {
        match self.bump() {
            Some(Tok::Ident(value)) => Ok(value),
            _ => Err(RelateError::new("expected an identifier")),
        }
    }

    fn expect_kind(&mut self, kind: TokKind) -> Result<(), RelateError> {
        if self.peek_kind(kind) {
            self.bump();
            return Ok(());
        }
        Err(RelateError::new(format!("expected {kind:?}")))
    }

    fn peek_kind(&self, kind: TokKind) -> bool {
        self.peek().is_some_and(|token| token.kind() == Some(kind))
    }

    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.index)
    }

    fn bump(&mut self) -> Option<Tok> {
        let token = self.tokens.get(self.index).cloned();
        if token.is_some() {
            self.index += 1;
        }
        token
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Int(i64),
    Float(f64),
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBrack,
    RBrack,
    Colon,
    Comma,
    Eq,
    Dot,
    Arrow,
    LeftArrow,
    Dash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBrack,
    RBrack,
    Colon,
    Comma,
    Eq,
    Dot,
    Arrow,
    LeftArrow,
    Dash,
}

impl Tok {
    fn kind(&self) -> Option<TokKind> {
        match self {
            Self::LParen => Some(TokKind::LParen),
            Self::RParen => Some(TokKind::RParen),
            Self::LBrace => Some(TokKind::LBrace),
            Self::RBrace => Some(TokKind::RBrace),
            Self::LBrack => Some(TokKind::LBrack),
            Self::RBrack => Some(TokKind::RBrack),
            Self::Colon => Some(TokKind::Colon),
            Self::Comma => Some(TokKind::Comma),
            Self::Eq => Some(TokKind::Eq),
            Self::Dot => Some(TokKind::Dot),
            Self::Arrow => Some(TokKind::Arrow),
            Self::LeftArrow => Some(TokKind::LeftArrow),
            Self::Dash => Some(TokKind::Dash),
            Self::Ident(_) | Self::Str(_) | Self::Int(_) | Self::Float(_) => None,
        }
    }
}

fn tokenize(input: &str) -> Result<Vec<Tok>, RelateError> {
    let chars: Vec<char> = input.chars().collect();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < chars.len() {
        let current = chars[index];
        if current.is_whitespace() {
            index += 1;
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if current == '<' && chars.get(index + 1) == Some(&'-') {
            tokens.push(Tok::LeftArrow);
            index += 2;
            continue;
        }
        if current == '-' && chars.get(index + 1) == Some(&'>') {
            tokens.push(Tok::Arrow);
            index += 2;
            continue;
        }
        if current == '-' || current.is_ascii_digit() {
            if current == '-' && !chars.get(index + 1).is_some_and(char::is_ascii_digit) {
                tokens.push(Tok::Dash);
                index += 1;
                continue;
            }
            tokens.push(lex_number(&chars, &mut index)?);
            continue;
        }
        let simple = match current {
            '(' => Some(Tok::LParen),
            ')' => Some(Tok::RParen),
            '{' => Some(Tok::LBrace),
            '}' => Some(Tok::RBrace),
            '[' => Some(Tok::LBrack),
            ']' => Some(Tok::RBrack),
            ':' => Some(Tok::Colon),
            ',' => Some(Tok::Comma),
            '=' => Some(Tok::Eq),
            '.' => Some(Tok::Dot),
            _ => None,
        };
        if let Some(token) = simple {
            tokens.push(token);
            index += 1;
            continue;
        }
        if current == '\'' || current == '"' {
            tokens.push(Tok::Str(lex_string(&chars, &mut index, current)?));
            continue;
        }
        if current.is_ascii_alphabetic() || current == '_' {
            let start = index;
            index += 1;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            let text: String = chars[start..index].iter().collect();
            tokens.push(Tok::Ident(text));
            continue;
        }
        return Err(RelateError::new(format!("unexpected character {current}")));
    }
    Ok(tokens)
}

fn lex_number(chars: &[char], index: &mut usize) -> Result<Tok, RelateError> {
    let start = *index;
    if chars[*index] == '-' {
        *index += 1;
    }
    while *index < chars.len() && chars[*index].is_ascii_digit() {
        *index += 1;
    }
    let mut dotted = false;
    if *index < chars.len()
        && chars[*index] == '.'
        && chars.get(*index + 1).is_some_and(char::is_ascii_digit)
    {
        dotted = true;
        *index += 1;
        while *index < chars.len() && chars[*index].is_ascii_digit() {
            *index += 1;
        }
    }
    let text: String = chars[start..*index].iter().collect();
    if dotted {
        let value = text
            .parse::<f64>()
            .map_err(|_| RelateError::new(format!("bad number {text}")))?;
        Ok(Tok::Float(value))
    } else {
        let value = text
            .parse::<i64>()
            .map_err(|_| RelateError::new(format!("bad number {text}")))?;
        Ok(Tok::Int(value))
    }
}

fn lex_string(chars: &[char], index: &mut usize, quote: char) -> Result<String, RelateError> {
    *index += 1;
    let mut value = String::new();
    while *index < chars.len() {
        let current = chars[*index];
        *index += 1;
        if current == '\\' {
            let Some(escaped) = chars.get(*index).copied() else {
                return Err(RelateError::new("unterminated string"));
            };
            *index += 1;
            value.push(match escaped {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            continue;
        }
        if current == quote {
            return Ok(value);
        }
        value.push(current);
    }
    Err(RelateError::new("unterminated string"))
}

fn split_statements(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote = None;
    while let Some(ch) = chars.next() {
        if let Some(open) = quote {
            current.push(ch);
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            } else if ch == open {
                quote = None;
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            current.push(ch);
            for next in chars.by_ref() {
                current.push(next);
                if next == '\n' {
                    break;
                }
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch == ';' {
            if !current.trim().is_empty() {
                parts.push(current.trim().to_string());
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

fn keyword_suggests_write(input: &str) -> bool {
    let mut chars = input.chars().peekable();
    let mut word = String::new();
    let mut quote = None;
    let mut comment = false;
    let mut write = false;
    let flush = |word: &mut String, write: &mut bool| {
        if matches!(
            word.as_str(),
            "CREATE" | "MERGE" | "SET" | "DELETE" | "REMOVE" | "DROP"
        ) {
            *write = true;
        }
        word.clear();
    };
    while let Some(ch) = chars.next() {
        if comment {
            if ch == '\n' {
                comment = false;
            }
            continue;
        }
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            comment = true;
            flush(&mut word, &mut write);
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            flush(&mut word, &mut write);
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch.to_ascii_uppercase());
        } else {
            flush(&mut word, &mut write);
        }
    }
    flush(&mut word, &mut write);
    write
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_then_create_is_a_write_and_a_string_is_not() {
        assert!(is_write("// note\nCREATE (n:Person)"));
        assert!(!is_write("MATCH (n) WHERE n.name = 'CREATE' RETURN n"));
        assert!(is_write("DELETE n"));
        assert!(!is_write("MATCH (n) RETURN n"));
    }

    #[test]
    fn parses_a_relationship_and_a_filter() {
        let statements = parse_script(
            "MATCH (a:Person)-[r:KNOWS]->(b) WHERE a.name = 'Ada' RETURN a.name, count(b)",
        )
        .unwrap_err();
        assert!(statements.message().contains("aggregate"));
        let statements =
            parse_script("MATCH (a:Person)-[r:KNOWS]->(b) WHERE a.name = 'Ada' RETURN a.name")
                .unwrap();
        match &statements[0] {
            Statement::Match { path, wheres, ret } => {
                assert_eq!(path.rels[0].ty.as_deref(), Some("KNOWS"));
                assert_eq!(wheres[0].value, Scalar::Str("Ada".to_string()));
                assert_eq!(ret.len(), 1);
            }
            Statement::Create(_) => panic!("expected MATCH"),
        }
    }

    #[test]
    fn edges_the_previous_suite_left_open() {
        let err = parse_script("CREATE (n:Person {name: 'Ada})").unwrap_err();
        assert!(err.message().contains("unterminated"), "{err}");

        let statements =
            parse_script("CREATE (a:Person {year: -1, ok: true, note: null})<-[:KNOWS]-(b)")
                .unwrap();
        match &statements[0] {
            Statement::Create(path) => {
                assert!(path.rels[0].incoming);
                assert_eq!(path.nodes[0].props.get("year"), Some(&Scalar::Int(-1)));
                assert_eq!(path.nodes[0].props.get("ok"), Some(&Scalar::Bool(true)));
                assert_eq!(path.nodes[0].props.get("note"), Some(&Scalar::Null));
            }
            Statement::Match { .. } => panic!("expected CREATE"),
        }

        let statements = parse_script("CREATE (n:Item); MATCH (n) RETURN n").unwrap();
        assert_eq!(statements.len(), 2);
        assert!(statements[0].is_write());
        assert!(!statements[1].is_write());
    }
}
