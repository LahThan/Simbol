//! Sums typed into Search ("12*7+3", "200*15%"), worked out (pure).

/// The answer to `text` when it is a sum; `None` for words, a bare number
/// or a sum without an answer (1/0).
pub fn eval(text: &str) -> Option<f64> {
    if is_date(text) {
        return None;
    }
    let mut s = Sum { chars: text.chars().map(|c| if c == '−' { '-' } else { c }).collect(), at: 0, depth: 0, worked: false };
    let v = s.expr()?;
    s.skip_spaces();
    (s.at == s.chars.len() && s.worked && v.is_finite()).then_some(v)
}

/// The answer to `text` as written in the result row, with a comma where
/// `text` has one.
pub fn answer(text: &str) -> Option<String> {
    let shown = shown(eval(text)?);
    Some(if text.contains(',') { shown.replace('.', ",") } else { shown })
}

/// "2024-12-12", "12/12/2024": a file is looked for, not a sum.
fn is_date(text: &str) -> bool {
    let text = text.trim();
    ['-', '/', '.'].iter().any(|sep| {
        let parts: Vec<&str> = text.split(*sep).collect();
        let [a, b, c] = parts.as_slice() else { return false };
        if !parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            return false;
        }
        // Allow year first or last, and both day/month orders.
        let year = |p: &str| matches!(p.len(), 2 | 4);
        let day_month = |x: &str, y: &str| {
            if x.len() > 2 || y.len() > 2 {
                return false;
            }
            let x = x.parse::<u8>().unwrap_or(0);
            let y = y.parse::<u8>().unwrap_or(0);
            (1..=12).contains(&x.min(y)) && x.max(y) <= 31
        };
        (year(a) && day_month(b, c)) || (year(c) && day_month(a, b))
    })
}

/// The answer as written in the result row: no needless zeros.
fn shown(v: f64) -> String {
    if v != 0.0 && v.abs() < 1e-10 {
        return format!("{v:e}");
    }
    // Scaling first can add a fractional part to an exact integer.
    let text = format!("{v:.10}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

/// The digits of a number, with a dot for a decimal comma ("1,5"). "1,000" is
/// a thousand to some and one to others, so it is no number here.
fn with_dot(digits: &str) -> Option<String> {
    let Some((whole, part)) = digits.split_once(',') else { return Some(digits.into()) };
    let thousands = part.len() == 3 && matches!(whole.len(), 1..=3) && !whole.starts_with('0');
    let decimal = !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()) && !whole.contains('.');
    (decimal && !thousands).then(|| format!("{whole}.{part}"))
}

/// Reads a sum from left to right; each level binds tighter than the last.
struct Sum {
    chars: Vec<char>,
    at: usize,
    depth: u8,
    /// There was something to work out: a bare number is no sum.
    worked: bool,
}

fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

impl Sum {
    // Each nested expression uses the UI thread's stack.
    fn nested(&mut self, read: fn(&mut Self) -> Option<f64>) -> Option<f64> {
        if self.depth >= 32 {
            return None;
        }
        self.depth += 1;
        let result = read(self);
        self.depth -= 1;
        result
    }

    fn skip_spaces(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    /// The next sign, past spaces.
    fn next(&mut self) -> Option<char> {
        self.skip_spaces();
        self.peek()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn eat(&mut self, any: &[char]) -> Option<char> {
        let c = self.next().filter(|c| any.contains(c))?;
        self.at += 1;
        Some(c)
    }

    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(op) = self.eat(&['+', '-']) {
            let r = self.term()?;
            v = finite(if op == '+' { v + r } else { v - r })?;
            self.worked = true;
        }
        Some(v)
    }

    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        while let Some(op) = self.eat(&['*', 'x', 'X', '×', '/', '÷']) {
            let r = self.unary()?;
            v = finite(if matches!(op, '/' | '÷') {
                if r == 0.0 {
                    return None;
                }
                v / r
            } else {
                v * r
            })?;
            self.worked = true;
        }
        Some(v)
    }

    /// A minus in front is taken after the power, as calculators do: -2^2 is -4.
    fn unary(&mut self) -> Option<f64> {
        if self.eat(&['-']).is_some() {
            return Some(-self.nested(Self::unary)?);
        }
        if self.eat(&['+']).is_some() {
            return self.nested(Self::unary);
        }
        self.power()
    }

    /// `^` groups to the right: 2^3^2 is 2^9, and 2^-1 is a half.
    fn power(&mut self) -> Option<f64> {
        let base = self.percent()?;
        if self.eat(&['^']).is_none() {
            return Some(base);
        }
        self.worked = true;
        finite(base.powf(self.nested(Self::unary)?))
    }

    fn percent(&mut self) -> Option<f64> {
        let v = self.atom()?;
        if self.eat(&['%']).is_some() {
            self.worked = true;
            return Some(v / 100.0);
        }
        Some(v)
    }

    fn atom(&mut self) -> Option<f64> {
        if self.eat(&['(']).is_some() {
            let v = self.nested(Self::expr)?;
            self.eat(&[')'])?;
            return Some(v);
        }
        self.skip_spaces();
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || matches!(c, '.' | ',')) {
            self.at += 1;
        }
        let digits = with_dot(&self.chars[start..self.at].iter().collect::<String>())?;
        let power = self.at;
        if matches!(self.peek(), Some('e' | 'E')) {
            self.at += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.at += 1;
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.at += 1;
            }
        }
        finite((digits + &self.chars[power..self.at].iter().collect::<String>()).parse().ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_follow_the_usual_order() {
        assert_eq!(eval("12*7+3"), Some(87.0));
        assert_eq!(eval("(2+3)^2"), Some(25.0));
        assert_eq!(eval("2^3^2"), Some(512.0));
        assert_eq!(eval("-4+10/4"), Some(-1.5));
        assert_eq!(eval(" 1 + 2 * 3 "), Some(7.0));
    }

    #[test]
    fn x_and_the_signs_on_keys_work_too() {
        assert_eq!(eval("6x7"), Some(42.0));
        assert_eq!(eval("6×7"), Some(42.0));
        assert_eq!(eval("42÷6"), Some(7.0));
        assert_eq!(eval("1.5*2"), Some(3.0));
        assert_eq!(eval("15%"), Some(0.15));
        assert_eq!(eval("200*15%"), Some(30.0));
    }

    #[test]
    fn a_decimal_comma_works_and_the_answer_has_one_too() {
        for (sum, is) in [("1,5*2", "3"), ("2,5+0,25", "2,75"), ("10/4,0", "2,5"), ("0,125*2", "0,25"), ("1234,567+1", "1235,567"), ("1,5e3+0,5", "1500,5")] {
            assert_eq!(answer(sum).as_deref(), Some(is), "{sum}");
        }
        assert_eq!(answer("1.5*3").as_deref(), Some("4.5"));
    }

    #[test]
    fn an_answer_that_looks_like_thousands_keeps_its_comma_and_makes_no_wrong_sum() {
        assert_eq!(answer("0,617*2").as_deref(), Some("1,234"));
        assert_eq!(answer("1,234*2"), None);
    }

    #[test]
    fn a_comma_that_could_mean_something_else_makes_no_sum() {
        for text in ["1,000+1", "12,345*2", "1.234,5+1", "1,234.5+1", "1,2,3+1", "1,+2", "1, 5+2", "1,5", "3,5 inch"] {
            assert_eq!(eval(text), None, "{text:?}");
        }
    }

    #[test]
    fn words_and_bare_numbers_are_not_sums() {
        for text in ["42", "-3", "2024 report", "notes", "", "x", "1/0", "(1+2", "1+", "2..5+1", "0^-1"] {
            assert_eq!(eval(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_minus_in_front_is_taken_after_the_power() {
        assert_eq!(eval("-2^2"), Some(-4.0));
        assert_eq!(eval("2^-1"), Some(0.5));
        assert_eq!(eval("(-2)^2"), Some(4.0));
    }

    #[test]
    fn spaces_inside_a_number_make_it_no_sum() {
        assert_eq!(eval("1 2+3"), None);
        assert_eq!(eval(" 12 + 3 "), Some(15.0));
    }

    #[test]
    fn dates_are_looked_for_not_worked_out() {
        for text in ["2024-12-12", "12/12/2024", "2024.12.12", "12-12-24", "31/1/2024", "1/31/2024", "2024-1-31"] {
            assert_eq!(eval(text), None, "{text:?}");
        }
        assert_eq!(eval("10/12"), Some(10.0 / 12.0));
        assert_eq!(eval("2024-12"), Some(2012.0));
    }

    #[test]
    fn chained_sums_that_cannot_be_dates_are_worked_out() {
        assert_eq!(eval("100-20-5"), Some(75.0));
        assert_eq!(eval("100/10/2"), Some(5.0));
        assert_eq!(eval("50-40-10"), Some(0.0));
        assert_eq!(eval("8/2/2"), Some(2.0));
    }

    #[test]
    fn a_large_integer_keeps_its_digits_in_the_result_row() {
        assert_eq!(shown(eval("1000000000000+1").unwrap()), "1000000000001");
    }

    #[test]
    fn answers_are_written_short() {
        assert_eq!(shown(87.0), "87");
        assert_eq!(shown(-1.5), "-1.5");
        assert_eq!(shown(1.0 / 3.0), "0.3333333333");
        assert_eq!(shown(1e20), "100000000000000000000");
        assert_eq!(shown(-0.0), "0");
    }

    #[test]
    fn a_power_cannot_turn_division_by_zero_into_an_answer() {
        for input in ["(1/0)^0", "1/(2÷0)", "1/(-0)", "(0/0)^0"] {
            assert_eq!(eval(input), None, "{input}");
        }
    }

    #[test]
    fn invalid_powers_and_overflow_do_not_disappear_in_later_steps() {
        for input in ["((-1)^0.5)^0", "1/(10^999)", "1/(10^200 * 10^200)", "1/(10^308 + 10^308)"] {
            assert_eq!(eval(input), None, "{input}");
        }
        assert_eq!(eval(&format!("1/{}", "9".repeat(400))), None);
    }

    #[test]
    fn deeply_nested_input_stops_but_long_flat_sums_still_work() {
        assert_eq!(eval(&format!("{}1+1{}", "(".repeat(500), ")".repeat(500))), None);
        assert_eq!(eval(&"1^".repeat(500)), None);
        assert_eq!(eval(&format!("{}1", "-".repeat(500))), None);
        assert_eq!(eval(&format!("{}1", "1+".repeat(500))), Some(501.0));
    }

    #[test]
    fn exponents_are_part_of_the_number_and_still_need_a_sum() {
        assert_eq!(eval("2.5e-3 * 1000"), Some(2.5));
        assert_eq!(eval("1E+3/4"), Some(250.0));
        for s in ["2e3", "3e + 2", "2e- + 1", "1e999+2", "2e3e4+1"] {
            assert_eq!(eval(s), None, "{s}");
        }
    }

    #[test]
    fn tiny_results_can_be_copied_back_into_a_sum() {
        assert_eq!(shown(1e-12), "1e-12");
        assert_eq!(shown(-1e-12), "-1e-12");
        assert_eq!(eval(&format!("{}*1e12", shown(1e-12))), Some(1.0));
        assert_eq!(shown(1e-10), "0.0000000001");
    }

    #[test]
    fn a_typeset_minus_works_as_a_sign_or_an_operator() {
        assert_eq!(eval("−2×3−4"), Some(-10.0));
        assert_eq!(eval("2^−3"), Some(0.125));
        assert_eq!(eval("1e−3*1000"), Some(1.0));
        assert_eq!(eval("a–b"), None);
    }

    #[test]
    fn positive_signs_work_in_sums_but_do_not_turn_phone_numbers_into_sums() {
        assert_eq!(eval("(+4)×(-3)"), Some(-12.0));
        assert_eq!(eval("2^+3"), Some(8.0));
        assert_eq!(eval("+12345"), None);
        assert_eq!(eval("2+"), None);
    }

    #[test]
    fn parentheses_disambiguate_calendar_dates_and_chained_division() {
        assert_eq!(eval("12/03/24"), None);
        assert_eq!(eval("(12/03)/24"), Some(4.0 / 24.0));
        assert_eq!(eval("-(50%)^2"), Some(-0.25));
        assert_eq!(eval("(-50%)^2"), Some(0.25));
        assert_eq!(eval("2^-2^2"), Some(0.0625));
    }
}
