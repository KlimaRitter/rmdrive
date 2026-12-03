//! Drawing page templates in the reMarkable `.template` format (software 3.x):
//! named constants, then items that are paths, text, or groups whose
//! children repeat across or down the page.  Numbers can be small formulas,
//! such as "templateWidth / 2 - templateHeight / 2"; these are evaluated by
//! a small parser of our own, never run as code.

use std::collections::HashMap;

use serde_json::Value;

use super::canvas::{helvetica_width, Canvas};

const MAX_TILES: usize = 20000; // Guards against templates that repeat endlessly

#[derive(Debug)]
pub struct TemplateError(pub String);

type R<T> = Result<T, TemplateError>;
type Env = HashMap<String, f64>;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Name(String),
    Op(&'static str),
}

const OPS: [&str; 19] = ["==", "!=", ">=", "<=", "&&", "||", "-", "+", "*", "/", "%", "(", ")", "<", ">", "?", ":", "!", ","];

fn tokenize(text: &str) -> R<Vec<Tok>> {
    let s = text.trim_end();
    let b = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let c = b[i];
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            out.push(Tok::Num(s[start..i].parse().map_err(|_| TemplateError(format!("Cannot read formula {text:?}")))?));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(s[start..i].to_string()));
            continue;
        }
        // "," is not part of the formula language
        match OPS.iter().find(|op| **op != "," && s[i..].starts_with(**op)) {
            Some(op) => {
                out.push(Tok::Op(op));
                i += op.len();
            }
            None => return Err(TemplateError(format!("Cannot read formula {text:?}"))),
        }
    }
    Ok(out)
}

/// A value: numbers, with booleans as in Python (True == 1).
#[derive(Clone, Copy, Debug)]
enum V {
    N(f64),
    B(bool),
}

impl V {
    fn num(self) -> f64 {
        match self {
            V::N(n) => n,
            V::B(b) => b as i32 as f64,
        }
    }
    fn truthy(self) -> bool {
        match self {
            V::N(n) => n != 0.0,
            V::B(b) => b,
        }
    }
}

struct Parser<'a> {
    toks: Vec<Tok>,
    i: usize,
    env: &'a Env,
    text: &'a str,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i)
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }
    fn take(&mut self, op: &str) -> R<()> {
        if !self.is_op(op) {
            return Err(TemplateError(format!("Expected {op:?} in formula {:?}", self.text)));
        }
        self.i += 1;
        Ok(())
    }
    fn parse(&mut self) -> R<V> {
        let v = self.ternary()?;
        if self.i != self.toks.len() {
            return Err(TemplateError(format!("Unexpected text in formula {:?}", self.text)));
        }
        Ok(v)
    }
    fn ternary(&mut self) -> R<V> {
        let cond = self.logic_or()?;
        if self.is_op("?") {
            self.i += 1;
            let a = self.ternary()?;
            self.take(":")?;
            let b = self.ternary()?;
            return Ok(if cond.truthy() { a } else { b });
        }
        Ok(cond)
    }
    fn logic_or(&mut self) -> R<V> {
        let mut v = self.logic_and()?;
        while self.is_op("||") {
            self.i += 1;
            let r = self.logic_and()?;
            v = V::B(v.truthy() || r.truthy());
        }
        Ok(v)
    }
    fn logic_and(&mut self) -> R<V> {
        let mut v = self.compare()?;
        while self.is_op("&&") {
            self.i += 1;
            let r = self.compare()?;
            v = V::B(v.truthy() && r.truthy());
        }
        Ok(v)
    }
    fn compare(&mut self) -> R<V> {
        let mut v = self.additive()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Op(o)) if ["<", ">", "<=", ">=", "==", "!="].contains(o) => *o,
                _ => break,
            };
            self.i += 1;
            let r = self.additive()?.num();
            let l = v.num();
            v = V::B(match op {
                "<" => l < r,
                ">" => l > r,
                "<=" => l <= r,
                ">=" => l >= r,
                "==" => l == r,
                _ => l != r,
            });
        }
        Ok(v)
    }
    fn additive(&mut self) -> R<V> {
        let mut v = self.multiplicative()?;
        while self.is_op("+") || self.is_op("-") {
            let plus = self.is_op("+");
            self.i += 1;
            let r = self.multiplicative()?.num();
            v = V::N(if plus { v.num() + r } else { v.num() - r });
        }
        Ok(v)
    }
    fn multiplicative(&mut self) -> R<V> {
        let mut v = self.unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Op(o)) if ["*", "/", "%"].contains(o) => *o,
                _ => break,
            };
            self.i += 1;
            let r = self.unary()?.num();
            let l = v.num();
            v = V::N(match op {
                "*" => l * r,
                _ if r == 0.0 => 0.0,
                "/" => l / r,
                // Python's % takes the sign of the divisor
                _ => l - r * (l / r).floor(),
            });
        }
        Ok(v)
    }
    fn unary(&mut self) -> R<V> {
        if self.is_op("-") {
            self.i += 1;
            return Ok(V::N(-self.unary()?.num()));
        }
        if self.is_op("+") {
            self.i += 1;
            return self.unary();
        }
        if self.is_op("!") {
            self.i += 1;
            return Ok(V::B(!self.unary()?.truthy()));
        }
        self.atom()
    }
    fn atom(&mut self) -> R<V> {
        let tok = self.peek().cloned();
        self.i += 1;
        match tok {
            Some(Tok::Num(n)) => Ok(V::N(n)),
            Some(Tok::Name(name)) => match name.as_str() {
                "true" => Ok(V::B(true)),
                "false" => Ok(V::B(false)),
                _ => self
                    .env
                    .get(&name)
                    .map(|v| V::N(*v))
                    .ok_or_else(|| TemplateError(format!("Unknown name {name:?} in formula {:?}", self.text))),
            },
            Some(Tok::Op("(")) => {
                let v = self.ternary()?;
                self.take(")")?;
                Ok(v)
            }
            other => Err(TemplateError(format!("Unexpected {other:?} in formula {:?}", self.text))),
        }
    }
}

/// The value of a number or formula.
pub fn evaluate(value: &Value, env: &Env) -> R<f64> {
    match value {
        Value::Bool(b) => Ok(*b as i32 as f64),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => {
            let toks = tokenize(s)?;
            Parser { toks, i: 0, env, text: s }.parse().map(V::num)
        }
        other => Err(TemplateError(format!("Unexpected value {other}"))),
    }
}

fn colour(text: Option<&Value>, default: Option<[f64; 4]>) -> Option<[f64; 4]> {
    let Some(Value::String(t)) = text else { return default };
    let Some(h) = t.strip_prefix('#') else { return default };
    if h.len() != 6 && h.len() != 8 {
        return default;
    }
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok().map(|v| v as f64 / 255.0);
    match (byte(0), byte(2), byte(4)) {
        (Some(r), Some(g), Some(b)) => {
            let a = if h.len() == 8 { byte(6) } else { Some(1.0) };
            match a {
                Some(a) => Some([r, g, b, a]),
                None => default,
            }
        }
        _ => default,
    }
}

struct Drawer<'c, 'r> {
    c: &'c mut Canvas<'r>,
    alpha: f64,
    area_bottom: f64,
    width: f64,
    tiles: usize,
    env: Env,
}

impl Drawer<'_, '_> {
    fn draw(&mut self, items: &[Value]) -> R<()> {
        let mut env = self.env.clone();
        env.insert("parentWidth".into(), self.env["templateWidth"]);
        env.insert("parentHeight".into(), self.env["templateHeight"]);
        for item in items {
            self.item(item, &env, 0.0, 0.0)?;
        }
        Ok(())
    }

    fn item(&mut self, item: &Value, env: &Env, ox: f64, oy: f64) -> R<()> {
        match item.get("type").and_then(Value::as_str) {
            Some("group") => self.group(item, env, ox, oy),
            Some("path") => self.path(item, env, ox, oy),
            Some("text") => self.text(item, env, ox, oy),
            _ => Ok(()),
        }
    }

    fn positions(&self, spec: Option<&Value>, start: f64, step: f64, low: f64, high: f64, env: &Env) -> R<Vec<f64>> {
        let Some(spec) = spec.filter(|s| !s.is_null()) else { return Ok(vec![start]) };
        if let Value::String(s) = spec {
            if ["down", "right", "up", "left", "infinite"].contains(&s.as_str()) {
                if step <= 0.5 {
                    return Ok(vec![start]);
                }
                let (mut first, mut last) = (start, start);
                if ["down", "right", "infinite"].contains(&s.as_str()) {
                    last = start + ((high - start) / step).floor() * step;
                }
                if ["up", "left", "infinite"].contains(&s.as_str()) {
                    first = start - ((start - low) / step).ceil() * step;
                }
                let count = ((last - first) / step).round() as i64 + 1;
                return Ok((0..count.max(0)).map(|i| first + i as f64 * step).collect());
            }
        }
        let count = evaluate(spec, env)? as i64;
        Ok((0..count.max(0)).map(|i| start + i as f64 * step).collect())
    }

    fn group(&mut self, item: &Value, env: &Env, ox: f64, oy: f64) -> R<()> {
        let empty = Value::Object(Default::default());
        let bbox = item.get("boundingBox").filter(|b| b.is_object()).unwrap_or(&empty);
        let get = |k: &str, d: f64| -> R<f64> {
            match bbox.get(k) {
                Some(v) => evaluate(v, env),
                None => Ok(d),
            }
        };
        let x = ox + get("x", 0.0)?;
        let y = oy + get("y", 0.0)?;
        let w = get("width", env["parentWidth"])?;
        let h = get("height", env["parentHeight"])?;
        let repeat = item.get("repeat").filter(|r| r.is_object()).unwrap_or(&empty);
        let xs = self.positions(repeat.get("columns"), x, w, 0.0, self.width, env)?;
        let ys = self.positions(repeat.get("rows"), y, h, 0.0, self.area_bottom, env)?;
        let mut child_env = env.clone();
        child_env.insert("parentWidth".into(), w);
        child_env.insert("parentHeight".into(), h);
        let children: Vec<Value> = item.get("children").and_then(Value::as_array).cloned().unwrap_or_default();
        for ty in &ys {
            for tx in &xs {
                self.tiles += 1;
                if self.tiles > MAX_TILES {
                    return Err(TemplateError("Template repeats too often".into()));
                }
                for child in &children {
                    self.item(child, &child_env, *tx, *ty)?;
                }
            }
        }
        Ok(())
    }

    fn path(&mut self, item: &Value, env: &Env, ox: f64, oy: f64) -> R<()> {
        let data: Vec<Value> = item.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut ops = String::new();
        let mut i = 0;
        let mut have_points = false;
        let num = |i: &mut usize| -> R<f64> {
            let v = data.get(*i).ok_or_else(|| TemplateError("path ends early".into()))?;
            *i += 1;
            evaluate(v, env)
        };
        let fmt = |v: f64| format!("{:.4}", v);
        while i < data.len() {
            let cmd = data[i].as_str().unwrap_or("").to_string();
            i += 1;
            match cmd.as_str() {
                "M" => {
                    let (x, y) = (num(&mut i)?, num(&mut i)?);
                    ops.push_str(&format!("{} {} m\n", fmt(ox + x), fmt(oy + y)));
                }
                "L" => {
                    let (x, y) = (num(&mut i)?, num(&mut i)?);
                    ops.push_str(&format!("{} {} l\n", fmt(ox + x), fmt(oy + y)));
                    have_points = true;
                }
                "C" => {
                    let v: Vec<f64> = (0..6).map(|_| num(&mut i)).collect::<R<_>>()?;
                    ops.push_str(&format!(
                        "{} {} {} {} {} {} c\n",
                        fmt(ox + v[0]),
                        fmt(oy + v[1]),
                        fmt(ox + v[2]),
                        fmt(oy + v[3]),
                        fmt(ox + v[4]),
                        fmt(oy + v[5])
                    ));
                    have_points = true;
                }
                "Z" => ops.push_str("h\n"),
                other => return Err(TemplateError(format!("Unsupported path command {other:?}"))),
            }
        }
        if !have_points {
            return Ok(());
        }
        let stroke = colour(item.get("strokeColor"), Some([0.0, 0.0, 0.0, 1.0])).unwrap();
        let fill = colour(item.get("fillColor"), None);
        let do_stroke = stroke[3] > 0.0;
        let do_fill = fill.is_some_and(|f| f[3] > 0.0);
        if do_stroke {
            self.c.stroke_rgb(stroke[0], stroke[1], stroke[2]);
            self.c.stroke_alpha(stroke[3] * self.alpha);
            let w = match item.get("strokeWidth") {
                Some(v) => evaluate(v, env)?,
                None => 1.0,
            };
            self.c.line_width(w.max(1.0));
        }
        if let (true, Some(f)) = (do_fill, fill) {
            self.c.fill_rgb(f[0], f[1], f[2]);
            self.c.fill_alpha(f[3] * self.alpha);
        }
        if do_stroke || do_fill {
            self.c.out.push_str(&ops);
            self.c.paint(do_stroke, do_fill);
        }
        Ok(())
    }

    fn text(&mut self, item: &Value, env: &Env, ox: f64, oy: f64) -> R<()> {
        let Some(text) = item.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) else {
            return Ok(());
        };
        let size = match item.get("fontSize") {
            Some(v) => evaluate(v, env)?,
            None => 24.0,
        };
        // Positions may depend on the text's own size, e.g. to centre it
        let mut env = env.clone();
        env.insert("textWidth".into(), helvetica_width(text, size));
        env.insert("textHeight".into(), size);
        let empty = Value::Object(Default::default());
        let pos = item.get("position").filter(|p| p.is_object()).unwrap_or(&empty);
        let x = ox + pos.get("x").map(|v| evaluate(v, &env)).transpose()?.unwrap_or(0.0);
        let y = oy + pos.get("y").map(|v| evaluate(v, &env)).transpose()?.unwrap_or(0.0);
        self.c.save();
        self.c.fill_rgb(0.0, 0.0, 0.0);
        self.c.fill_alpha(self.alpha);
        // Positions are the top left of the text; the canvas has y down
        self.c.translate(x, y + size * 0.8);
        self.c.scale(1.0, -1.0);
        self.c.helvetica(size, text);
        self.c.restore();
        Ok(())
    }
}

/// Draw `template` (parsed JSON) on the canvas, whose origin is the
/// template's top left, in screen pixels with y down.  `width` and `height`
/// are the template's size; `page_height` may be larger, for long pages.
pub fn draw(c: &mut Canvas, template: &Value, width: f64, height: f64, page_height: f64, alpha: f64) -> R<()> {
    let mut env: Env = HashMap::new();
    env.insert("templateWidth".into(), width);
    env.insert("templateHeight".into(), height);
    env.insert("paperOriginX".into(), width / 2.0 - height / 2.0);
    if let Some(constants) = template.get("constants").and_then(Value::as_array) {
        for constant in constants {
            if let Some(obj) = constant.as_object() {
                for (name, value) in obj {
                    let v = evaluate(value, &env)?;
                    env.insert(name.clone(), v);
                }
            }
        }
    }
    let items: Vec<Value> = template.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    c.save();
    c.clip_rect(0.0, 0.0, width, page_height);
    let result = Drawer { c, alpha, area_bottom: page_height, width, tiles: 0, env }.draw(&items);
    c.restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn evaluates_formulas() {
        let env: Env = HashMap::from([("templateWidth".into(), 1404.0), ("templateHeight".into(), 1872.0), ("mobileMaxWidth".into(), 1000.0)]);
        assert_eq!(evaluate(&json!("templateWidth / 2 - templateHeight / 2"), &env).unwrap(), -234.0);
        assert_eq!(evaluate(&json!("templateWidth > mobileMaxWidth ? 270 : 5"), &env).unwrap(), 270.0);
        assert_eq!(evaluate(&json!("-7 % 3"), &env).unwrap(), 2.0);
        assert_eq!(evaluate(&json!("1 / 0"), &env).unwrap(), 0.0);
        assert!(evaluate(&json!("__import__"), &env).is_err());
        assert!(evaluate(&json!("1 +"), &env).is_err());
    }
}
