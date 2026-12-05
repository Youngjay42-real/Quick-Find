//! Small arithmetic parser. No `eval`, no names, no functions except a trailing percent.

/// Parse a calculator query. `None` when the input is not a safe expression.
pub fn parse_calc(input: &str) -> Option<f64> {
    if input.chars().count() > 64 {
        return None;
    }
    if !input.chars().all(is_allowed_char) {
        return None;
    }
    let mut expr = input.trim();
    if let Some(stripped) = expr.strip_suffix('=') {
        expr = stripped.trim_end();
    }
    if expr.is_empty() || expr.contains('=') {
        return None;
    }
    if let Some(percent) = trailing_percent(expr) {
        return Some(percent);
    }
    let mut parser = Parser {
        bytes: expr.as_bytes(),
        index: 0,
    };
    let value = parser.parse_expr()?;
    parser.skip();
    if parser.index != parser.bytes.len() || !value.is_finite() {
        return None;
    }
    Some(value)
}

/// Format a calculator result. Whole numbers inside `1e15` have no decimal point.
pub fn format_calc(number: f64) -> String {
    if !number.is_finite() {
        return "NaN".to_string();
    }
    if number == 0.0 {
        return "0".to_string();
    }
    let rounded = number.round();
    if (number - rounded).abs() < 1e-9 && rounded.abs() <= 1e15 {
        return format!("{}", rounded as i64);
    }
    let mut text = format!("{number:.8}");
    if !text.contains('e') && !text.contains('E') && text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text.is_empty() || text == "-" {
        "0".to_string()
    } else {
        text
    }
}

fn is_allowed_char(ch: char) -> bool {
    ch.is_ascii_digit()
        || ch.is_ascii_whitespace()
        || matches!(
            ch,
            '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | '.' | '='
        )
}

/// A sole number with one trailing `%` (optional spaces) is `n/100`.
fn trailing_percent(expr: &str) -> Option<f64> {
    let (body, after) = expr.rsplit_once('%')?;
    if !after.trim().is_empty() {
        return None;
    }
    let body = body.trim();
    if body.is_empty() || has_operator(body) {
        return None;
    }
    let number: f64 = body.parse().ok()?;
    if number.is_finite() {
        Some(number / 100.0)
    } else {
        None
    }
}

fn has_operator(body: &str) -> bool {
    let rest = if body.starts_with('+') || body.starts_with('-') {
        &body[1..]
    } else {
        body
    };
    rest.chars()
        .any(|ch| matches!(ch, '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')'))
}

fn as_small_int(number: f64) -> Option<i32> {
    if !number.is_finite() {
        return None;
    }
    let rounded = number.round();
    if (number - rounded).abs() > 1e-9 || !(-8.0..=12.0).contains(&rounded) {
        return None;
    }
    Some(rounded as i32)
}

fn pow_int(base: f64, exp: i32) -> Option<f64> {
    if exp == 0 {
        return Some(1.0);
    }
    if base == 0.0 {
        return if exp > 0 { Some(0.0) } else { None };
    }
    let negative = exp < 0;
    let mut exponent = exp.unsigned_abs();
    let mut result = 1.0f64;
    let mut factor = base;
    while exponent > 0 {
        if exponent & 1 == 1 {
            result *= factor;
        }
        exponent >>= 1;
        if exponent > 0 {
            factor *= factor;
        }
    }
    if !result.is_finite() {
        return None;
    }
    if negative {
        if result == 0.0 {
            return None;
        }
        let inverse = 1.0 / result;
        if inverse.is_finite() {
            Some(inverse)
        } else {
            None
        }
    } else {
        Some(result)
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    index: usize,
}

impl<'a> Parser<'a> {
    fn skip(&mut self) {
        while self.index < self.bytes.len() && self.bytes[self.index].is_ascii_whitespace() {
            self.index += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip();
        self.bytes.get(self.index).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.index += 1;
        Some(byte)
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut value = self.parse_term()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.bump();
                    value += self.parse_term()?;
                }
                Some(b'-') => {
                    self.bump();
                    value -= self.parse_term()?;
                }
                _ => break,
            }
        }
        if value.is_finite() {
            Some(value)
        } else {
            None
        }
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut value = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.bump();
                    value *= self.parse_unary()?;
                }
                Some(b'/') => {
                    self.bump();
                    let right = self.parse_unary()?;
                    if right == 0.0 {
                        return None;
                    }
                    value /= right;
                }
                Some(b'%') => {
                    self.bump();
                    let right = self.parse_unary()?;
                    if right == 0.0 {
                        return None;
                    }
                    value %= right;
                }
                _ => break,
            }
        }
        if value.is_finite() {
            Some(value)
        } else {
            None
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        if self.peek() == Some(b'+') {
            self.bump();
            return self.parse_unary();
        }
        if self.peek() == Some(b'-') {
            self.bump();
            return Some(-self.parse_unary()?);
        }
        self.parse_power()
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_primary()?;
        if self.peek() == Some(b'^') {
            self.bump();
            let exponent = self.parse_unary()?;
            let exponent = as_small_int(exponent)?;
            return pow_int(base, exponent);
        }
        Some(base)
    }

    fn parse_primary(&mut self) -> Option<f64> {
        if self.peek() == Some(b'(') {
            self.bump();
            let value = self.parse_expr()?;
            if self.bump() != Some(b')') {
                return None;
            }
            return Some(value);
        }
        self.parse_number()
    }

    fn parse_number(&mut self) -> Option<f64> {
        self.skip();
        let start = self.index;
        let mut saw_digit = false;
        let mut saw_dot = false;
        while self.index < self.bytes.len() {
            let byte = self.bytes[self.index];
            if byte.is_ascii_digit() {
                saw_digit = true;
                self.index += 1;
            } else if byte == b'.' && !saw_dot {
                saw_dot = true;
                self.index += 1;
            } else {
                break;
            }
        }
        if !saw_digit {
            return None;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.index]).ok()?;
        let number: f64 = text.parse().ok()?;
        if number.is_finite() {
            Some(number)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_percent_and_rejects() {
        assert_eq!(parse_calc("2+2"), Some(4.0));
        assert_eq!(parse_calc("2+2="), Some(4.0));
        assert_eq!(parse_calc("  2 + 2  "), Some(4.0));
        assert_eq!(parse_calc("(2+3)*4"), Some(20.0));
        assert_eq!(parse_calc("2^8"), Some(256.0));
        assert_eq!(parse_calc("2^-1"), Some(0.5));
        assert_eq!(parse_calc("50%"), Some(0.5));
        assert_eq!(parse_calc("50 %"), Some(0.5));
        assert_eq!(parse_calc("10%3"), Some(1.0));
        assert_eq!(parse_calc("8/2/2"), Some(2.0));
        assert_eq!(parse_calc("2*3+4"), Some(10.0));
        assert_eq!(parse_calc("2*(3+4)"), Some(14.0));
        assert_eq!(parse_calc("10/0"), None);
        assert_eq!(parse_calc("firefox"), None);
        assert_eq!(parse_calc("2+2=="), None);
        assert_eq!(parse_calc("2^13"), None);
        assert_eq!(parse_calc("4^0.5"), None);
        assert_eq!(parse_calc(&"1+".repeat(40)), None);
        assert_eq!(parse_calc(""), None);
    }

    #[test]
    fn format_trims_whole_numbers_and_zeros() {
        assert_eq!(format_calc(4.0), "4");
        assert_eq!(format_calc(-3.0), "-3");
        assert_eq!(format_calc(0.0), "0");
        assert_eq!(format_calc(0.5), "0.5");
        assert_eq!(format_calc(1.5), "1.5");
        assert_eq!(format_calc(1.25), "1.25");
        assert_eq!(format_calc(parse_calc("2+2").unwrap()), "4");
        assert_eq!(format_calc(parse_calc("(2+3)*4").unwrap()), "20");
        assert_eq!(format_calc(parse_calc("2^8").unwrap()), "256");
        assert_eq!(format_calc(parse_calc("50%").unwrap()), "0.5");
    }
}
