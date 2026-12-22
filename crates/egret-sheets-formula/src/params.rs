//! SQL fragments with bound parameters.
//!
//! The compiler never concatenates user text into SQL. A [`Frag`] is SQL text plus the parameters its `?`
//! placeholders bind, and it can only be built from three sources:
//!
//! * `&'static str` — literal SQL written in this crate;
//! * [`Frag::param`] — a user string, bound as a parameter;
//! * [`Frag::ident`] — an identifier, always double-quoted.
//!
//! Composing fragments concatenates text and parameters together, so placeholder order and parameter order can
//! never drift apart, even when a fragment is repeated inside a larger expression.

/// A bound SQL literal, in placeholder order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlParam {
    Text(String),
}

/// SQL text with the parameters bound by its placeholders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Frag {
    pub(crate) text: String,
    pub(crate) params: Vec<SqlParam>,
}

/// Something that can be appended to a [`Frag`].
pub trait Part {
    fn append_to(&self, out: &mut Frag);
}

impl Part for &'static str {
    fn append_to(&self, out: &mut Frag) {
        out.text.push_str(self);
    }
}

impl Part for Frag {
    fn append_to(&self, out: &mut Frag) {
        out.text.push_str(&self.text);
        out.params.extend(self.params.iter().cloned());
    }
}

impl Part for &Frag {
    fn append_to(&self, out: &mut Frag) {
        (*self).append_to(out);
    }
}

impl<P: Part> Part for Option<P> {
    fn append_to(&self, out: &mut Frag) {
        if let Some(p) = self {
            p.append_to(out);
        }
    }
}

impl Frag {
    pub fn new() -> Self {
        Frag::default()
    }

    /// SQL written in this crate (never user text).
    pub fn lit(text: &'static str) -> Self {
        Frag {
            text: text.to_string(),
            params: Vec::new(),
        }
    }

    /// A user string, bound as a parameter. The only way user text enters a [`Frag`] as a value.
    pub fn param(value: impl Into<String>) -> Self {
        Frag {
            text: "?".to_string(),
            params: vec![SqlParam::Text(value.into())],
        }
    }

    /// A double-quoted identifier. The only way a user name enters a [`Frag`] as an identifier.
    pub fn ident(name: &str) -> Self {
        Frag {
            text: crate::trino::q_ident(name),
            params: Vec::new(),
        }
    }

    /// Text built from numbers and fixed keywords only (never from user strings). Crate-private on purpose.
    pub(crate) fn trusted(text: String) -> Self {
        Frag {
            text,
            params: Vec::new(),
        }
    }

    pub fn push(&mut self, part: impl Part) -> &mut Self {
        part.append_to(self);
        self
    }

    pub fn sql(&self) -> &str {
        &self.text
    }

    pub fn params(&self) -> &[SqlParam] {
        &self.params
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Joins fragments with a literal separator.
    pub fn join(parts: &[Frag], sep: &'static str) -> Frag {
        let mut out = Frag::new();
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                out.push(sep);
            }
            out.push(p);
        }
        out
    }
}

/// Builds a [`Frag`] from a list of parts: `&'static str` literals and fragments.
#[macro_export]
macro_rules! sql {
    ($($part:expr),* $(,)?) => {{
        let mut f = $crate::params::Frag::new();
        $( f.push($part); )*
        f
    }};
}
