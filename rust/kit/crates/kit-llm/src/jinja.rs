//! Chat-template environment with Hugging Face `transformers` semantics (`chat_template_utils.py`
//! `_compile_jinja_template`): trim_blocks + lstrip_blocks, Python string methods (pycompat), and the
//! Python-side helpers templates rely on once tools are passed in:
//! * `tojson` = `json.dumps(x, ensure_ascii=False, indent=None, separators=None, sort_keys=False)`
//!   (", " / ": " separators, raw non-ASCII, no HTML escaping, kwargs accepted — minijinja's builtin
//!   escapes `<>&'` and rejects `ensure_ascii`),
//! * `string` = Python `str()` (`True`/`False`/`None`), used by Qwen3.5 for argument values,
//! * `raise_exception(msg)`.
//!
//! Schema `default` booleans are wrapped in [`PyBool`] so that `'…' ~ default` concatenation (GigaChat's
//! TypeScript tool rendering) prints `True`/`False` like Python while `tojson` still emits `true`/`false`.
use crate::LlmError;
use minijinja::value::{Kwargs, Object, ObjectRepr, Value, ValueKind};
use minijinja::{Error, ErrorKind};
use std::fmt;
use std::sync::Arc;

/// A Python `bool` whose `str()` is `True`/`False` (see the module docs).
#[derive(Debug, Clone, Copy)]
pub struct PyBool(pub bool);

impl Object for PyBool {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }
    fn is_true(self: &Arc<Self>) -> bool {
        self.0
    }
    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0 { "True" } else { "False" })
    }
}

/// Keys whose boolean values are rendered through `~` by known templates.
const PY_BOOL_KEYS: [&str; 2] = ["default", "defalut_value"];

/// `serde_json::Value` → template value, keeping the map iteration order (minijinja is built with
/// `preserve_order`; serde_json maps iterate in key order unless its own `preserve_order` is on).
pub fn json_to_value(v: &serde_json::Value) -> Value {
    json_to_value_keyed(v, None)
}

/// An ordered template map.
pub fn map<K: Into<Value>>(entries: impl IntoIterator<Item = (K, Value)>) -> Value {
    Value::from(entries.into_iter().map(|(k, v)| (k.into(), v)).collect::<indexmap::IndexMap<Value, Value>>())
}

fn json_to_value_keyed(v: &serde_json::Value, key: Option<&str>) -> Value {
    use serde_json::Value as J;
    match v {
        J::Null => Value::from(()),
        J::Bool(b) if key.is_some_and(|k| PY_BOOL_KEYS.contains(&k)) => Value::from_object(PyBool(*b)),
        J::Bool(b) => Value::from(*b),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::from(i)
            } else if let Some(u) = n.as_u64() {
                Value::from(u)
            } else {
                Value::from(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        J::String(s) => Value::from(s.as_str()),
        J::Array(a) => Value::from(a.iter().map(|x| json_to_value_keyed(x, None)).collect::<Vec<_>>()),
        J::Object(o) => map(o.iter().map(|(k, x)| (k.as_str(), json_to_value_keyed(x, Some(k))))),
    }
}

/// Renders `template` with `ctx` the way transformers does.
pub fn render(template: &str, ctx: &Value) -> Result<String, LlmError> {
    let mut env = minijinja::Environment::new();
    env.set_syntax(
        minijinja::syntax::SyntaxConfig::builder()
            .trim_blocks(true)
            .lstrip_blocks(true)
            .build()
            .map_err(|e| LlmError::Template(e.to_string()))?,
    );
    env.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
    env.add_filter("tojson", tojson_filter);
    env.add_filter("string", |v: Value| Value::from(py_str(&v)));
    env.add_function("raise_exception", |msg: String| -> Result<Value, Error> {
        Err(Error::new(ErrorKind::InvalidOperation, msg))
    });
    env.add_template("chat", template).map_err(|e| LlmError::Template(e.to_string()))?;
    let tpl = env.get_template("chat").map_err(|e| LlmError::Template(e.to_string()))?;
    tpl.render(ctx).map_err(|e| LlmError::Template(format!("{e:#}")))
}

fn tojson_filter(value: Value, kwargs: Kwargs) -> Result<Value, Error> {
    let ensure_ascii: Option<bool> = kwargs.get("ensure_ascii")?;
    let indent: Option<Value> = kwargs.get("indent")?;
    let separators: Option<Value> = kwargs.get("separators")?;
    let sort_keys: Option<bool> = kwargs.get("sort_keys")?;
    kwargs.assert_all_used()?;
    let mut opts = PyJson { ensure_ascii: ensure_ascii.unwrap_or(false), sort_keys: sort_keys.unwrap_or(false), ..PyJson::default() };
    if let Some(ind) = indent.filter(|v| !v.is_none() && !v.is_undefined()) {
        opts.indent = Some(match ind.as_str() {
            Some(s) => s.to_owned(),
            None => " ".repeat(ind.as_i64().unwrap_or(0).max(0) as usize),
        });
        opts.item_sep = ",".into();
    }
    if let Some(sep) = separators.filter(|v| !v.is_none() && !v.is_undefined()) {
        let parts: Vec<Value> = sep.try_iter()?.collect();
        if let [a, b] = parts.as_slice() {
            opts.item_sep = a.as_str().unwrap_or(",").to_owned();
            opts.key_sep = b.as_str().unwrap_or(":").to_owned();
        }
    }
    let mut out = String::new();
    opts.write(&value, &mut out, 0)?;
    Ok(Value::from_safe_string(out))
}

/// `json.dumps` options.
#[derive(Clone, Debug)]
pub struct PyJson {
    pub ensure_ascii: bool,
    pub indent: Option<String>,
    pub item_sep: String,
    pub key_sep: String,
    pub sort_keys: bool,
}

impl Default for PyJson {
    fn default() -> Self {
        PyJson { ensure_ascii: false, indent: None, item_sep: ", ".into(), key_sep: ": ".into(), sort_keys: false }
    }
}

impl PyJson {
    /// `json.dumps(value)` with these options.
    pub fn dumps(&self, value: &Value) -> Result<String, Error> {
        let mut out = String::new();
        self.write(value, &mut out, 0)?;
        Ok(out)
    }

    fn newline(&self, out: &mut String, depth: usize) {
        if let Some(ind) = &self.indent {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(ind);
            }
        }
    }

    fn write(&self, v: &Value, out: &mut String, depth: usize) -> Result<(), Error> {
        if let Some(b) = v.downcast_object_ref::<PyBool>() {
            out.push_str(if b.0 { "true" } else { "false" });
            return Ok(());
        }
        match v.kind() {
            ValueKind::Undefined | ValueKind::None => out.push_str("null"),
            ValueKind::Bool => out.push_str(if v.is_true() { "true" } else { "false" }),
            ValueKind::Number => out.push_str(&py_number(v)),
            ValueKind::String => write_json_str(v.as_str().unwrap_or_default(), self.ensure_ascii, out),
            ValueKind::Map => {
                let mut keys: Vec<Value> = v.try_iter()?.collect();
                if self.sort_keys {
                    keys.sort();
                }
                if keys.is_empty() {
                    out.push_str("{}");
                    return Ok(());
                }
                out.push('{');
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push_str(&self.item_sep);
                    }
                    self.newline(out, depth + 1);
                    let key = match k.kind() {
                        ValueKind::String => k.as_str().unwrap_or_default().to_owned(),
                        ValueKind::None => "null".into(),
                        ValueKind::Bool => (if k.is_true() { "true" } else { "false" }).into(),
                        _ => py_str(k),
                    };
                    write_json_str(&key, self.ensure_ascii, out);
                    out.push_str(&self.key_sep);
                    self.write(&v.get_item(k)?, out, depth + 1)?;
                }
                self.newline(out, depth);
                out.push('}');
            }
            ValueKind::Seq | ValueKind::Iterable => {
                let items: Vec<Value> = v.try_iter()?.collect();
                if items.is_empty() {
                    out.push_str("[]");
                    return Ok(());
                }
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(&self.item_sep);
                    }
                    self.newline(out, depth + 1);
                    self.write(item, out, depth + 1)?;
                }
                self.newline(out, depth);
                out.push(']');
            }
            _ => {
                return Err(Error::new(ErrorKind::InvalidOperation, format!("Object of type {} is not JSON serializable", v.kind())));
            }
        }
        Ok(())
    }
}

/// JSON string literal (Python `json.encoder.py_encode_basestring[_ascii]`).
pub fn write_json_str(s: &str, ensure_ascii: bool, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python `repr` of an int / float value.
fn py_number(v: &Value) -> String {
    if v.is_integer() {
        return v.to_string();
    }
    let f = f64::try_from(v.clone()).unwrap_or(f64::NAN);
    py_float(f)
}

/// Python `float.__repr__` (shortest round-trip digits; scientific below 1e-4 and from 1e16).
pub fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let sci = format!("{f:e}"); // e.g. "1.5e-5"
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if (-4..16).contains(&exp) {
        let s = format!("{f}");
        if s.contains('.') { s } else { format!("{s}.0") }
    } else {
        format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// Python `str(x)` for template values.
pub fn py_str(v: &Value) -> String {
    if let Some(b) = v.downcast_object_ref::<PyBool>() {
        return if b.0 { "True" } else { "False" }.into();
    }
    match v.kind() {
        ValueKind::None => "None".into(),
        ValueKind::Undefined => String::new(),
        ValueKind::Bool => if v.is_true() { "True" } else { "False" }.into(),
        ValueKind::Number => py_number(v),
        ValueKind::String => v.as_str().unwrap_or_default().to_owned(),
        ValueKind::Seq | ValueKind::Map | ValueKind::Iterable => py_repr(v),
        _ => v.to_string(),
    }
}

/// Python `repr(x)` (lists / dicts / strings with single quotes).
fn py_repr(v: &Value) -> String {
    match v.kind() {
        ValueKind::String => {
            let s = v.as_str().unwrap_or_default();
            if s.contains('\'') && !s.contains('"') {
                format!("\"{s}\"")
            } else {
                format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n"))
            }
        }
        ValueKind::Seq | ValueKind::Iterable => {
            let items: Vec<String> = v.try_iter().map(|it| it.map(|x| py_repr(&x)).collect()).unwrap_or_default();
            format!("[{}]", items.join(", "))
        }
        ValueKind::Map => {
            let items: Vec<String> = v
                .try_iter()
                .map(|it| {
                    it.map(|k| format!("{}: {}", py_repr(&k), py_repr(&v.get_item(&k).unwrap_or_default()))).collect()
                })
                .unwrap_or_default();
            format!("{{{}}}", items.join(", "))
        }
        _ => py_str(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: &str, ctx: serde_json::Value) -> String {
        render(t, &json_to_value(&ctx)).unwrap()
    }

    #[test]
    fn tojson_matches_python_json_dumps() {
        let ctx = serde_json::json!({"x": {"b": [1, 2.5, true, null], "a": "<я>\"\n"}});
        assert_eq!(r("{{ x | tojson }}", ctx.clone()), r#"{"a": "<я>\"\n", "b": [1, 2.5, true, null]}"#);
        assert_eq!(r("{{ x | tojson(ensure_ascii=True) }}", ctx.clone()), r#"{"a": "<\u044f>\"\n", "b": [1, 2.5, true, null]}"#);
        assert_eq!(r("{{ x.b | tojson(indent=2) }}", ctx), "[\n  1,\n  2.5,\n  true,\n  null\n]");
        assert_eq!(r("{{ {} | tojson }}{{ [] | tojson }}", serde_json::json!({})), "{}[]");
    }

    #[test]
    fn python_str_and_bool_concat() {
        let ctx = serde_json::json!({"p": {"default": false, "flag": true}, "n": 3, "f": 1.0});
        assert_eq!(r("{{ p.flag | string }} {{ n | string }} {{ f | string }}", ctx.clone()), "True 3 1.0");
        assert_eq!(r("{{ 'd: ' ~ p.default }} {{ p | tojson }}", ctx.clone()), r#"d: False {"default": false, "flag": true}"#);
        assert_eq!(r("{% if p.default %}y{% else %}n{% endif %}", ctx), "n");
    }

    #[test]
    fn floats_like_python_repr() {
        assert_eq!(py_float(1.0), "1.0");
        assert_eq!(py_float(0.1), "0.1");
        assert_eq!(py_float(1e-5), "1e-05");
        assert_eq!(py_float(1.5e16), "1.5e+16");
        assert_eq!(py_float(123456.0), "123456.0");
    }

    #[test]
    fn raise_exception_is_an_error() {
        assert!(render("{{ raise_exception('boom') }}", &Value::from(())).is_err());
    }
}
