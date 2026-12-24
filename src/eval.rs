//! Bounded calculator for the current selection. This grammar only permits
//! numbers, constants, arithmetic and a fixed list of pure math functions.

use std::f64::consts::{E, PI, TAU};

const MAX_INPUT: usize = 4096;
const MAX_DEPTH: usize = 48;
const MAX_TERMS: usize = 512;
const MAX_ARGS: usize = 64;

/// Returns no result for malformed expressions, domain errors, overflow or
/// inputs outside the interactive calculation budget. Angles are in radians.
pub fn evaluate(selection: &str) -> Option<String> {
    if selection.is_empty() || selection.len() > MAX_INPUT {
        return None;
    }
    let input = selection.trim();
    let mut parser = Parser {
        text: input.strip_suffix('=').unwrap_or(input),
        budget: MAX_TERMS,
    };
    let value = parser.expression(0, 0)?;
    parser.space();
    if !parser.text.is_empty() {
        return None;
    }
    Some(render(value))
}

fn render(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.fract() == 0.0 && value.abs() <= (1u64 << 53) as f64 {
        return value.to_string();
    }
    // Round floating-point noise (e.g. 0.1 + 0.2) to 15 significant digits.
    let scientific = format!("{value:.14e}");
    if !(1e-9..1e16).contains(&value.abs()) {
        let (fraction, exponent) = scientific.split_once('e').unwrap();
        return format!(
            "{}e{exponent}",
            fraction.trim_end_matches('0').trim_end_matches('.')
        );
    }
    scientific.parse::<f64>().unwrap_or(value).to_string()
}

struct Parser<'a> {
    text: &'a str,
    budget: usize,
}

impl<'a> Parser<'a> {
    fn space(&mut self) {
        self.text = self.text.trim_start();
    }

    fn peek(&mut self) -> Option<char> {
        self.space();
        self.text.chars().next()
    }

    fn take(&mut self, token: &str) -> bool {
        self.space();
        if let Some(rest) = self.text.strip_prefix(token) {
            self.text = rest;
            true
        } else {
            false
        }
    }

    // Pratt binding powers. Powers are right associative and bind more
    // tightly than unary minus, while factorial binds tighter than powers.
    fn expression(&mut self, min_bp: u8, depth: usize) -> Option<f64> {
        if depth >= MAX_DEPTH {
            return None;
        }
        self.budget = self.budget.checked_sub(1)?;
        let mut value = match self.peek()? {
            '+' | '-' | '−' | '√' => {
                let op = self.peek()?;
                self.text = &self.text[op.len_utf8()..];
                let n = self.expression(5, depth + 1)?;
                match op {
                    '+' => n,
                    '√' => n.sqrt(),
                    _ => -n,
                }
            }
            '(' => {
                self.text = &self.text[1..];
                let n = self.expression(0, depth + 1)?;
                self.take(")").then_some(n)?
            }
            '0'..='9' | '.' => self.number()?,
            'π' => {
                self.text = &self.text['π'.len_utf8()..];
                PI
            }
            c if c.is_ascii_alphabetic() => self.identifier(depth)?,
            _ => return None,
        };
        loop {
            if !value.is_finite() {
                return None;
            }
            let Some(op) = self.peek() else { break };
            let (left, right) = match op {
                '+' | '-' | '−' => (1, 2),
                '*' if self.text.starts_with("**") => (7, 7),
                '*' | '×' | '/' | '÷' | '%' => (3, 4),
                '^' => (7, 7),
                '!' => (9, 10),
                _ => break,
            };
            if left < min_bp {
                break;
            }
            self.budget = self.budget.checked_sub(1)?;
            self.text = &self.text[op.len_utf8()..];
            if op == '!' {
                value = factorial(value)?;
                continue;
            }
            if op == '%' && matches!(self.peek(), None | Some(')' | ',')) {
                value /= 100.;
                continue;
            }
            if op == '*' && left == 7 {
                self.text = &self.text[1..];
            }
            let rhs = self.expression(right, depth + 1)?;
            value = match op {
                '+' => value + rhs,
                '-' | '−' => value - rhs,
                '*' if left == 7 => value.powf(rhs),
                '*' | '×' => value * rhs,
                '/' | '÷' => value / rhs,
                '%' => value % rhs,
                '^' => value.powf(rhs),
                _ => return None,
            };
        }
        Some(value)
    }

    fn number(&mut self) -> Option<f64> {
        let input = self.text;
        if let Some(s) = input
            .strip_prefix("0x")
            .or_else(|| input.strip_prefix("0X"))
        {
            let n = s.bytes().take_while(u8::is_ascii_hexdigit).count();
            let value = u64::from_str_radix(&s[..n], 16).ok()?;
            self.text = &s[n..];
            // Reject integer literals that would silently lose low bits.
            return ((value as f64) as u128 == u128::from(value)).then_some(value as f64);
        }
        let bytes = input.as_bytes();
        let mut n = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if bytes.get(n) == Some(&b'.') {
            n += 1;
            n += bytes[n..].iter().take_while(|b| b.is_ascii_digit()).count();
        }
        if matches!(bytes.get(n), Some(b'e' | b'E')) {
            n += 1;
            if matches!(bytes.get(n), Some(b'+' | b'-')) {
                n += 1;
            }
            n += bytes[n..].iter().take_while(|b| b.is_ascii_digit()).count();
        }
        let token = &input[..n];
        let value = token.parse::<f64>().ok()?;
        self.text = &input[n..];
        if token.bytes().all(|b| b.is_ascii_digit())
            && value as u128 != token.parse::<u128>().ok()?
        {
            return None;
        }
        Some(value)
    }

    fn identifier(&mut self, depth: usize) -> Option<f64> {
        let len = self
            .text
            .bytes()
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        if len > 12 {
            return None;
        }
        let name = self.text[..len].to_ascii_lowercase();
        self.text = &self.text[len..];
        let mut args = Vec::new();
        if self.take("(") {
            if !self.take(")") {
                loop {
                    if args.len() >= MAX_ARGS {
                        return None;
                    }
                    args.push(self.expression(0, depth + 1)?);
                    if self.take(")") {
                        break;
                    }
                    if !self.take(",") {
                        return None;
                    }
                }
            }
        } else if !matches!(name.as_str(), "pi" | "e" | "tau") {
            return None;
        }
        function(&name, &args)
    }
}

fn factorial(value: f64) -> Option<f64> {
    if !(0.0..=170.0).contains(&value) || value.fract() != 0.0 {
        return None;
    }
    Some((2..=value as u32).fold(1.0, |acc, n| acc * f64::from(n)))
}

fn function(name: &str, args: &[f64]) -> Option<f64> {
    Some(match (name, args) {
        ("pi", []) => PI,
        ("e", []) => E,
        ("tau", []) => TAU,
        ("abs", [x]) => x.abs(),
        ("sqrt", [x]) => x.sqrt(),
        ("cbrt", [x]) => x.cbrt(),
        ("pow", [x, n]) => x.powf(*n),
        ("hypot", [x, y]) => x.hypot(*y),
        ("exp", [x]) => x.exp(),
        ("ln", [x]) => x.ln(),
        ("log" | "log10" | "lg", [x]) => x.log10(),
        ("log2", [x]) => x.log2(),
        ("log", [x, b]) => x.log(*b),
        ("sin", [x]) => x.sin(),
        ("cos", [x]) => x.cos(),
        ("tan", [x]) if x.cos().abs() > f64::EPSILON => x.tan(),
        ("asin", [x]) => x.asin(),
        ("acos", [x]) => x.acos(),
        ("atan", [x]) => x.atan(),
        ("atan2", [y, x]) => y.atan2(*x),
        ("sinh", [x]) => x.sinh(),
        ("cosh", [x]) => x.cosh(),
        ("tanh", [x]) => x.tanh(),
        ("deg", [x]) => x.to_degrees(),
        ("rad", [x]) => x.to_radians(),
        ("floor", [x]) => x.floor(),
        ("ceil", [x]) => x.ceil(),
        ("trunc", [x]) => x.trunc(),
        ("round", [x]) => x.round(),
        ("round", [x, n]) if n.fract() == 0. && n.abs() <= 15. => {
            let scale = 10f64.powi(*n as i32);
            (x * scale).round() / scale
        }
        ("fac" | "factorial", [x]) => factorial(*x)?,
        ("min", values) => values.iter().copied().reduce(f64::min)?,
        ("max", values) => values.iter().copied().reduce(f64::max)?,
        ("sum", values) if !values.is_empty() => values.iter().sum(),
        ("avg" | "mean", values) if !values.is_empty() => {
            values.iter().sum::<f64>() / values.len() as f64
        }
        ("clamp", [n, min, max]) if min <= max => n.clamp(*min, *max),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic_and_formatting() {
        for (input, result) in [
            ("200*100.0", "20000"),
            (" 200 × 100.0 = ", "20000"),
            ("2+3*4", "14"),
            ("(2+3)*4", "20"),
            ("2^3^2", "512"),
            ("2**3", "8"),
            ("-2^2", "-4"),
            ("(-2)^2", "4"),
            ("2^-3", "0.125"),
            ("42÷2−1", "20"),
            ("17%5", "2"),
            ("0.1+0.2", "0.3"),
            ("-.0", "0"),
            ("250*20%", "50"),
            ("0xFf + 0X01", "256"),
            ("2e3 + 1.5E-2", "2000.015"),
            (".5+2.", "2.5"),
            ("1e-20", "1e-20"),
            ("5!", "120"),
            ("2*3!^2", "72"),
            ("60/3/2", "10"),
            ("3--2", "5"),
            ("1\n + 2", "3"),
        ] {
            assert_eq!(evaluate(input).as_deref(), Some(result), "{input}");
        }
    }
    #[test]
    fn finite_math_and_constants() {
        for (input, result) in [
            ("sqrt(25)+√9", "8"),
            ("abs(-4)+round(3.14159,2)", "7.14"),
            ("fac(0)", "1"),
            ("sin(pi/2)+cos(0)", "2"),
            ("ln(e)", "1"),
            ("log(100)+log2(8)", "5"),
            ("log(81,3)", "4"),
            ("pow(3,2)+hypot(3,4)", "14"),
            ("deg(π)", "180"),
            ("min(10,max(2,5),8)", "5"),
            ("clamp(17,0,3)", "3"),
            ("avg(-4,2,8)", "2"),
            ("floor(-.2)+ceil(1.2)", "1"),
            ("round(tau,3)", "6.283"),
        ] {
            assert_eq!(evaluate(input).as_deref(), Some(result), "{input}");
        }
    }
    #[test]
    fn invalid_inputs_are_inert() {
        for s in [
            "",
            "  ",
            "1+",
            ".",
            "e3",
            "1e-",
            "1.2.3",
            "0x",
            "0xg1",
            "0xFFFFFFFFFFFFFFFF",
            "9007199254740993",
            "(1+2",
            "3)",
            "2(3)",
            "1 2",
            "1==",
            "3=2",
            "NaN",
            "inf",
            "1e9999",
            "1/0",
            "0/0",
            "10%0",
            "(-1)^.5",
            "sqrt(-1)",
            "log(0)",
            "fac(-1)",
            "171!",
            "1.2!",
            "tan(pi/2)",
            "min()",
            "avg()",
            "pi(1)",
            "sqrt()",
            "sin(1,2)",
            "sum(,1)",
            "sum(1,)",
            "clamp(1,3,2)",
            "1;exit()",
            "env(PATH)",
            "unknown(1)",
            "file:///abc",
            "计算 2+2",
        ] {
            assert_eq!(evaluate(s), None, "{s}");
        }
    }
    #[test]
    fn budget_is_bounded() {
        for input in [
            "1".repeat(MAX_INPUT + 1),
            format!("{}1{}", "(".repeat(500), ")".repeat(500)),
            format!("{}0", "-".repeat(500)),
            format!("{}1", "2^".repeat(500)),
            format!("{}1", "1+".repeat(512)),
            format!("sum({}0)", "1,".repeat(65)),
        ] {
            assert_eq!(evaluate(&input), None);
        }
    }
}
