//! Bound application-owned trees before recursive coercion, encoding or drop.

use crate::{
    ExtensionValue,
    dynamic::{Expr, InputType},
    input::{Input, Value},
};

pub(crate) use crate::scalars::serde_json::MAX_DEPTH;

pub(crate) trait Nested: Sized {
    fn fits(&self, remaining: usize) -> bool;
    fn drain(self, pending: &mut Vec<Self>);

    /// Keep ordinary inputs allocation-free. On rejection consume the entire
    /// tree iteratively, including siblings beyond the first invalid branch.
    fn bounded(self) -> Option<Self> {
        if self.fits(MAX_DEPTH) {
            return Some(self);
        }
        self.discard();
        None
    }

    fn discard(self) {
        let mut pending = vec![self];
        while let Some(node) = pending.pop() {
            node.drain(&mut pending);
        }
    }
}

impl Nested for Value<'_> {
    fn fits(&self, remaining: usize) -> bool {
        match self {
            Self::List(items) => remaining > 0 && items.iter().all(|v| v.fits(remaining - 1)),
            Self::Object(fields) => {
                remaining > 0
                    && fields.iter().all(|(_, v)| match v {
                        Input::Value(v) => v.fits(remaining - 1),
                        Input::Missing | Input::Null => true,
                    })
            }
            _ => true,
        }
    }

    fn drain(self, pending: &mut Vec<Self>) {
        match self {
            Self::List(items) => pending.extend(items),
            Self::Object(fields) => {
                pending.extend(fields.into_iter().filter_map(|(_, v)| v.into_option()));
            }
            _ => {}
        }
    }
}

impl Nested for ExtensionValue {
    fn fits(&self, remaining: usize) -> bool {
        match self {
            Self::List(items) => remaining > 0 && items.iter().all(|v| v.fits(remaining - 1)),
            Self::Map(fields) => remaining > 0 && fields.values().all(|v| v.fits(remaining - 1)),
            _ => true,
        }
    }

    fn drain(self, pending: &mut Vec<Self>) {
        match self {
            Self::List(items) => pending.extend(items),
            Self::Map(fields) => pending.extend(fields.into_values()),
            _ => {}
        }
    }
}

impl Nested for Expr {
    fn fits(&self, remaining: usize) -> bool {
        match self {
            Self::List(items) => remaining > 0 && items.iter().all(|v| v.fits(remaining - 1)),
            Self::Object(fields) => {
                remaining > 0 && fields.iter().all(|(_, v)| v.fits(remaining - 1))
            }
            _ => true,
        }
    }

    fn drain(self, pending: &mut Vec<Self>) {
        match self {
            Self::List(items) => pending.extend(items),
            Self::Object(fields) => pending.extend(fields.into_iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

impl Nested for InputType {
    fn fits(&self, remaining: usize) -> bool {
        // A nullable wrapper may surround each list and its final item.
        let mut ty = self;
        let mut lists = 0;
        let mut wrappers = 0;
        while let Self::List(inner) | Self::Nullable(inner) = ty {
            lists += usize::from(matches!(ty, Self::List(_)));
            wrappers += 1;
            if lists > remaining || wrappers > 2 * remaining + 1 {
                return false;
            }
            ty = inner;
        }
        true
    }

    fn drain(self, pending: &mut Vec<Self>) {
        if let Self::List(inner) | Self::Nullable(inner) = self {
            pending.push(*inner);
        }
    }
}
