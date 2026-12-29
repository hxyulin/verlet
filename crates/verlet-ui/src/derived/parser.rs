//! Parse to postfix order so a long expression cannot overflow the evaluator stack.
use super::{Binary, Difference, MAX_DEPTH, MAX_NODES, Number, Unary, Window};
use crate::HISTORY_US;
use verlet_core::Unit;

pub(super) enum Token {
    Reference(String),
    Literal(Number),
    Unary(Unary),
    Binary(Binary),
    Convert(Unit),
    Difference(Difference),
    Window(u64, Window),
}

/// Read direct signal references in order, including quoted workspace keys.
///
/// # Errors
/// Returns the same syntax diagnostics as formula compilation.
pub fn references(text: &str) -> Result<Vec<String>, String> {
    Ok(parse(text)?
        .into_iter()
        .filter_map(|token| match token {
            Token::Reference(key) => Some(key),
            _ => None,
        })
        .collect())
}

/// Parse one formula duration, such as `15ms`, without floating-point rounding.
///
/// # Errors
/// Rejects trailing input, fractional microseconds and durations outside the history budget.
pub fn duration_us(text: &str) -> Result<u64, String> {
    let mut parser = Parser {
        text,
        pos: 0,
        tokens: Vec::new(),
    };
    let value = parser.duration()?;
    parser.space();
    if !parser.rest().is_empty() {
        return Err(parser.error("unexpected trailing input"));
    }
    Ok(value)
}

pub(super) fn parse(text: &str) -> Result<Vec<Token>, String> {
    let mut parser = Parser {
        text,
        pos: 0,
        tokens: Vec::new(),
    };
    parser.expression(0, 1)?;
    parser.space();
    if !parser.rest().is_empty() {
        return Err(parser.error("unexpected trailing input"));
    }
    Ok(parser.tokens)
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    tokens: Vec<Token>,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    fn error(&self, message: &str) -> String {
        format!("{message} at byte {}", self.pos)
    }

    fn space(&mut self) {
        self.pos = self.text.len() - self.rest().trim_start().len();
    }

    fn take(&mut self, c: char) -> bool {
        self.space();
        if !self.rest().starts_with(c) {
            return false;
        }
        self.pos += c.len_utf8();
        true
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.take(c) {
            Ok(())
        } else {
            Err(self.error(&format!("expected '{c}'")))
        }
    }

    fn emit(&mut self, token: Token) -> Result<(), String> {
        if self.tokens.len() >= MAX_NODES {
            return Err(self.error("expression exceeds 256 nodes"));
        }
        self.tokens.push(token);
        Ok(())
    }

    fn expression(&mut self, min: u8, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(self.error("expression exceeds depth 32"));
        }
        if self.take('-') {
            self.expression(3, depth + 1)?;
            self.emit(Token::Unary(Unary::Negate))?;
        } else if self.take('(') {
            self.expression(0, depth + 1)?;
            self.expect(')')?;
        } else if self
            .rest()
            .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        {
            let number = self.number()?;
            self.emit(Token::Literal(number))?;
        } else {
            let name = self.identifier()?;
            if self.take('(') {
                self.call(name, depth + 1)?;
            } else {
                self.emit(Token::Reference(name.into()))?;
            }
        }
        loop {
            self.space();
            let (precedence, op) = match self.rest().as_bytes().first() {
                Some(b'+') => (1, Binary::Add),
                Some(b'-') => (1, Binary::Subtract),
                Some(b'*') => (2, Binary::Multiply),
                Some(b'/') => (2, Binary::Divide),
                _ => break,
            };
            if precedence < min {
                break;
            }
            self.pos += 1;
            self.expression(precedence + 1, depth + 1)?;
            self.emit(Token::Binary(op))?;
        }
        Ok(())
    }

    fn call(&mut self, name: &str, depth: usize) -> Result<(), String> {
        let token = if name == "ref" {
            Token::Reference(self.quoted()?)
        } else {
            self.expression(0, depth)?;
            match name {
                "abs" => Token::Unary(Unary::Absolute),
                "float" => Token::Unary(Unary::Float),
                "delta" => Token::Difference(Difference::Delta),
                "derivative" => Token::Difference(Difference::Derivative),
                "moving_mean" | "rms" => {
                    self.expect(',')?;
                    let kind = if name == "rms" {
                        Window::Rms
                    } else {
                        Window::Mean
                    };
                    Token::Window(self.duration()?, kind)
                }
                "offset" => {
                    self.expect(',')?;
                    self.expression(0, depth)?;
                    Token::Binary(Binary::Offset)
                }
                "convert" => {
                    self.expect(',')?;
                    Token::Convert(
                        self.quoted()?
                            .parse()
                            .map_err(|_| self.error("invalid unit"))?,
                    )
                }
                _ => return Err(self.error(&format!("unknown function '{name}'"))),
            }
        };
        self.expect(')')?;
        self.emit(token)
    }

    fn identifier(&mut self) -> Result<&'a str, String> {
        let rest = self.rest();
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            return Err(self.error("expected a signal, number or function"));
        }
        let n = rest
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        self.pos += n;
        Ok(&rest[..n])
    }

    fn quoted(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut text = String::new();
        let mut escape = false;
        for c in self.rest().chars() {
            self.pos += c.len_utf8();
            if escape {
                if !matches!(c, '"' | '\\') {
                    return Err(self.error("unsupported escape"));
                }
                text.push(c);
                escape = false;
            } else {
                match c {
                    '"' => return Ok(text),
                    '\\' => escape = true,
                    _ => text.push(c),
                }
            }
        }
        Err(self.error("unterminated string"))
    }

    fn digits(&mut self) -> &'a str {
        let start = self.pos;
        self.pos += self.rest().bytes().take_while(u8::is_ascii_digit).count();
        &self.text[start..self.pos]
    }

    fn number(&mut self) -> Result<Number, String> {
        let start = self.pos;
        self.digits();
        if self.rest().starts_with('.') {
            self.pos += 1;
            self.digits();
        }
        if self.rest().starts_with(['e', 'E']) {
            self.pos += 1;
            if self.rest().starts_with(['+', '-']) {
                self.pos += 1;
            }
            self.digits();
        }
        let raw = &self.text[start..self.pos];
        if raw.contains(['.', 'e', 'E']) {
            raw.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .map(Number::Float)
                .ok_or_else(|| self.error("expected a finite number"))
        } else {
            raw.parse()
                .map(Number::Integer)
                .map_err(|_| self.error("integer out of range"))
        }
    }

    // Decimal place values keep sub-microsecond inputs from rounding into range.
    fn duration(&mut self) -> Result<u64, String> {
        self.space();
        let whole = self.digits();
        let fraction = if self.rest().starts_with('.') {
            self.pos += 1;
            self.digits().trim_end_matches('0')
        } else {
            ""
        };
        self.space();
        let places = match self.identifier()? {
            "s" => 6,
            "ms" => 3,
            "us" => 0,
            _ => return Err(self.error("expected us, ms or s")),
        };
        if fraction.len() > places {
            return Err(self.error("expected whole microseconds"));
        }
        let digits = format!("{whole}{fraction:0<places$}");
        digits
            .parse::<u64>()
            .ok()
            .filter(|v| (1..=HISTORY_US).contains(v))
            .ok_or_else(|| self.error("duration must be between 1 us and 10 s"))
    }
}
