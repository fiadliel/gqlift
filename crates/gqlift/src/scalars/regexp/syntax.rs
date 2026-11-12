//! RFC 9485 syntax checking and mapping to Rust regex syntax.
//!
//! Literal characters are emitted as hex escapes to avoid backend-specific
//! anchors, class operations, and other extensions. Parsing is iterative so
//! deeply nested patterns cannot overflow the call stack.

use std::{fmt::Write as _, iter::Peekable, str::CharIndices};

use super::CompileError;

struct Parser<'a> {
    chars: Peekable<CharIndices<'a>>,
    length: usize,
    output: String,
}

impl Parser<'_> {
    fn offset(&mut self) -> usize {
        self.chars.peek().map_or(self.length, |(offset, _)| *offset)
    }

    fn error(&mut self) -> CompileError {
        CompileError::Syntax {
            offset: self.offset(),
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().map(|(_, ch)| *ch)
    }

    fn take(&mut self, ch: char) -> bool {
        if self.peek() == Some(ch) {
            self.chars.next();
            true
        } else {
            false
        }
    }

    fn literal(&mut self, ch: char) {
        write!(self.output, "\\x{{{:x}}}", u32::from(ch)).expect("writing to a String");
    }

    // Called after the backslash. Returns a character for single-character
    // escapes, or emits a Unicode category and returns None.
    fn escape(&mut self) -> Result<Option<char>, CompileError> {
        let Some((offset, ch)) = self.chars.next() else {
            return Err(self.error());
        };
        let value = match ch {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '(' | ')' | '*' | '+' | '-' | '.' | '?' | '[' | '\\' | ']' | '^' | '{' | '|' | '}' => {
                ch
            }
            'p' | 'P' => {
                if !self.take('{') {
                    return Err(self.error());
                }
                let category_offset = self.offset();
                let mut category = String::new();
                while self.peek().is_some_and(|ch| ch.is_ascii_alphabetic()) {
                    category.push(self.chars.next().expect("peeked character").1);
                }
                if !self.take('}') {
                    return Err(self.error());
                }
                if !matches!(
                    category.as_str(),
                    "L" | "Ll"
                        | "Lm"
                        | "Lo"
                        | "Lt"
                        | "Lu"
                        | "M"
                        | "Mc"
                        | "Me"
                        | "Mn"
                        | "N"
                        | "Nd"
                        | "Nl"
                        | "No"
                        | "P"
                        | "Pc"
                        | "Pd"
                        | "Pe"
                        | "Pf"
                        | "Pi"
                        | "Po"
                        | "Ps"
                        | "Z"
                        | "Zl"
                        | "Zp"
                        | "Zs"
                        | "S"
                        | "Sc"
                        | "Sk"
                        | "Sm"
                        | "So"
                        | "C"
                        | "Cc"
                        | "Cf"
                        | "Cn"
                        | "Co"
                ) {
                    return Err(CompileError::Syntax {
                        offset: category_offset,
                    });
                }
                write!(self.output, "\\{ch}{{{category}}}").expect("writing to a String");
                return Ok(None);
            }
            _ => return Err(CompileError::Syntax { offset }),
        };
        Ok(Some(value))
    }

    fn class_char(&mut self) -> Result<Option<char>, CompileError> {
        match self.chars.next() {
            Some((_, '\\')) => self.escape(),
            Some((offset, '[' | ']' | '-')) => Err(CompileError::Syntax { offset }),
            None => Err(self.error()),
            Some((_, ch)) => Ok(Some(ch)),
        }
    }

    fn class(&mut self) -> Result<(), CompileError> {
        self.output.push('[');
        if self.take('^') {
            self.output.push('^');
        }
        let mut nonempty = false;
        if self.take('-') {
            self.literal('-');
            nonempty = true;
        }
        while self.peek() != Some(']') {
            let offset = self.offset();
            if nonempty && self.take('-') {
                if self.peek() != Some(']') {
                    return Err(CompileError::Syntax { offset });
                }
                self.literal('-');
                break;
            }
            let start = self.class_char()?;
            if let Some(ch) = start {
                self.literal(ch);
            }
            nonempty = true;
            let offset = self.offset();
            if self.take('-') {
                if self.peek() == Some(']') {
                    self.literal('-');
                    break;
                }
                if start.is_none() {
                    return Err(CompileError::Syntax { offset });
                }
                self.output.push('-');
                let offset = self.offset();
                let Some(end) = self.class_char()? else {
                    return Err(CompileError::Syntax { offset });
                };
                self.literal(end);
            }
        }
        if !nonempty || !self.take(']') {
            return Err(self.error());
        }
        self.output.push(']');
        Ok(())
    }

    fn digits(&mut self) -> bool {
        let mut found = false;
        while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
            self.output.push(self.chars.next().expect("peeked digit").1);
            found = true;
        }
        found
    }
}

/// Map an already validated I-Regexp to an ECMAScript Unicode pattern.
/// Follows [RFC 9485 §5.3]'s dot replacement and whole-string wrapper, retaining
/// property escapes for `u` mode. Additionally preserve the literal anchors and
/// escaped hyphens permitted by §3, which the mapping guidance does not address.
/// JSON Schema stores the pattern without `/` delimiters or flags.
///
/// [RFC 9485 §5.3]: https://www.rfc-editor.org/rfc/rfc9485.html#section-5.3
pub(super) fn json_pattern(expression: &str) -> String {
    let mut output = String::from("^(?:");
    let mut chars = expression.chars();
    let mut in_class = false;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let escaped = chars.next().expect("validated escape");
                // RFC 9485 §3 permits this SingleCharEsc; ECMAScript Unicode
                // mode disallows an escaped hyphen outside a class.
                if escaped == '-' && !in_class {
                    output.push_str(r"\x2d");
                } else {
                    output.push('\\');
                    output.push(escaped);
                }
            }
            '[' => {
                in_class = true;
                output.push(ch);
            }
            ']' => {
                in_class = false;
                output.push(ch);
            }
            '.' if !in_class => output.push_str(r"[^\n\r]"),
            // RFC 9485 §3 includes these in NormalChar; §4 requires XSD
            // semantics. Escape them so ECMAScript treats them as literals.
            '^' | '$' if !in_class => {
                output.push('\\');
                output.push(ch);
            }
            _ => output.push(ch),
        }
    }
    output.push_str(")$");
    output
}

pub(super) fn translate(expression: &str) -> Result<String, CompileError> {
    let mut parser = Parser {
        chars: expression.char_indices().peekable(),
        length: expression.len(),
        output: String::from(r"\A(?:"),
    };
    let mut depth = 0_usize;
    let mut can_quantify = false;
    while let Some((offset, ch)) = parser.chars.next() {
        match ch {
            '(' => {
                depth += 1;
                parser.output.push_str("(?:");
                can_quantify = false;
            }
            ')' => {
                if depth == 0 {
                    return Err(CompileError::Syntax { offset });
                }
                depth -= 1;
                parser.output.push(')');
                can_quantify = true;
            }
            '|' => {
                parser.output.push('|');
                can_quantify = false;
            }
            '*' | '+' | '?' | '{' => {
                if !can_quantify {
                    return Err(CompileError::Syntax { offset });
                }
                parser.output.push(ch);
                if ch == '{' {
                    if !parser.digits() {
                        return Err(parser.error());
                    }
                    if parser.take(',') {
                        parser.output.push(',');
                        parser.digits();
                    }
                    if !parser.take('}') {
                        return Err(parser.error());
                    }
                    parser.output.push('}');
                }
                can_quantify = false;
            }
            ']' | '}' => return Err(CompileError::Syntax { offset }),
            '[' => {
                parser.class()?;
                can_quantify = true;
            }
            '.' => {
                parser.output.push_str(r"[^\n\r]");
                can_quantify = true;
            }
            '\\' => {
                if let Some(ch) = parser.escape()? {
                    parser.literal(ch);
                }
                can_quantify = true;
            }
            ch => {
                parser.literal(ch);
                can_quantify = true;
            }
        }
    }
    if depth != 0 {
        return Err(parser.error());
    }
    parser.output.push_str(r")\z");
    Ok(parser.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_point_to_the_invalid_token_or_missing_input() {
        for (pattern, expected) in [
            (r"\d+", 1),
            (r"é\d+", 3),
            ("[a[b]", 2),
            (r"\p{Greek}+", 3),
            (r"[\p{Bad}]", 4),
            (r"\p{L!}", 4),
            (r"\p{L", 4),
            (r"[a-\p{L}]", 3),
            ("a{2!}", 3),
            ("[a", 2),
            ("(", 1),
            ("é)", 2),
        ] {
            let CompileError::Syntax { offset } = translate(pattern).unwrap_err() else {
                panic!("expected a syntax error for {pattern:?}");
            };
            assert_eq!(offset, expected, "{pattern:?}");
        }
    }
}
