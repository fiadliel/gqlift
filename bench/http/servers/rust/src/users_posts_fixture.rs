//! Port of the reference users/posts fixture. Request parsing, fresh rows,
//! yielding sources, counters, and extension serialization match that baseline.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use serde_json::Value;
use snafu::{OptionExt, ensure};

#[derive(Debug, snafu::Snafu)]
pub enum RequestError {
    #[snafu(display("{name} must be an integer from {min} to {max}"))]
    Integer {
        name: &'static str,
        min: u64,
        max: u64,
    },
    #[snafu(display("{name} must be a non-empty string"))]
    Text { name: &'static str },
    #[snafu(display("delay_index must be a non-negative integer"))]
    DelayIndex,
}

/// One request, validated as every engine must validate it.
#[derive(Clone, Debug)]
pub struct Request {
    pub operation: String,
    pub query: String,
    pub rows: usize,
    pub string_bytes: usize,
    pub unique_keys: usize,
    pub pattern: String,
    pub delay_index: Option<u64>,
}

impl Request {
    pub fn parse(body: &Value) -> Result<Self, RequestError> {
        let integer = |name: &'static str, min: u64, max: u64| {
            let value = body
                .get(name)
                .and_then(Value::as_u64)
                .filter(|value| (min..=max).contains(value))
                .and_then(|value| usize::try_from(value).ok());
            value.context(IntegerSnafu { name, min, max })
        };
        let text = |name: &'static str| {
            body.get(name)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .context(TextSnafu { name })
        };
        let rows = integer("rows", 1, 1000)?;
        let unique_keys = integer("unique_keys", 1, 1000)?;
        ensure!(
            unique_keys <= rows,
            IntegerSnafu {
                name: "unique_keys",
                min: 1_u64,
                max: rows as u64,
            }
        );
        Ok(Self {
            operation: text("operation")?,
            query: text("query")?,
            rows,
            string_bytes: integer("string_bytes", 16, 4096)?,
            unique_keys,
            pattern: text("pattern")?,
            delay_index: match body.get("delay_index") {
                None => None,
                Some(index) => Some(index.as_u64().context(DelayIndexSnafu)?),
            },
        })
    }
}

/// The eight-digit hex key, then `pattern` repeated to `string_bytes` bytes.
fn name(key: usize, string_bytes: usize, pattern: &str) -> String {
    format!("{key:08x}")
        + &pattern
            .chars()
            .cycle()
            .take(string_bytes - 8)
            .collect::<String>()
}

#[derive(Clone, Copy)]
pub struct User(pub usize);
#[derive(Clone, Copy)]
pub struct Post(pub usize);

/// One request's data and source counters.
pub struct Fixture {
    pub delays: [u64; 2],
    data: FixtureRows,
    loads: AtomicUsize,
    post_keys: AtomicUsize,
    title_keys: AtomicUsize,
}

/// Immutable source rows, optionally shared across requests by the control.
pub struct FixtureData {
    pub users: Vec<User>,
    pub names: Vec<String>,
    /// Each key's posts: itself, the next key, and itself again.
    pub posts: Vec<Vec<Post>>,
}

enum FixtureRows {
    Owned(FixtureData),
    Shared(Arc<FixtureData>),
}

impl FixtureData {
    pub fn new(request: &Request) -> Self {
        let unique = request.unique_keys;
        Self {
            users: (0..request.rows)
                .map(|index| User(index % unique))
                .collect(),
            names: (0..unique)
                .map(|key| name(key, request.string_bytes, &request.pattern))
                .collect(),
            posts: (0..unique)
                .map(|key| vec![Post(key), Post((key + 1) % unique), Post(key)])
                .collect(),
        }
    }
}

impl std::ops::Deref for Fixture {
    type Target = FixtureData;
    fn deref(&self) -> &Self::Target {
        match &self.data {
            FixtureRows::Owned(data) => data,
            FixtureRows::Shared(data) => data,
        }
    }
}

impl Fixture {
    pub fn new(request: &Request, delays: [u64; 2]) -> Self {
        Self::with_rows(FixtureRows::Owned(FixtureData::new(request)), delays)
    }

    pub fn with_data(data: Arc<FixtureData>, delays: [u64; 2]) -> Self {
        Self::with_rows(FixtureRows::Shared(data), delays)
    }

    fn with_rows(data: FixtureRows, delays: [u64; 2]) -> Self {
        Self {
            delays,
            data,
            loads: AtomicUsize::new(0),
            post_keys: AtomicUsize::new(0),
            title_keys: AtomicUsize::new(0),
        }
    }

    /// Record one post batch, then wait for its requested delay.
    pub async fn load_posts(&self, keys: usize) {
        self.loads.fetch_add(1, Ordering::Relaxed);
        self.post_keys.fetch_add(keys, Ordering::Relaxed);
        wait(self.delays[0]).await;
    }

    /// Record one title batch, then wait for its requested delay.
    pub async fn load_titles(&self, keys: usize) {
        self.loads.fetch_add(1, Ordering::Relaxed);
        self.title_keys.fetch_add(keys, Ordering::Relaxed);
        wait(self.delays[1]).await;
    }

    /// Append the reference diagnostics to the current encoder's envelope.
    pub fn append_extensions(&self, mut body: Vec<u8>) -> Vec<u8> {
        assert_eq!(body.pop(), Some(b'}'));
        let extensions = Extensions {
            post_delay_ms: self.delays[0],
            title_delay_ms: self.delays[1],
            loads: self.loads.load(Ordering::Relaxed),
            post_keys: self.post_keys.load(Ordering::Relaxed),
            title_keys: self.title_keys.load(Ordering::Relaxed),
        };
        body.extend_from_slice(b",\"extensions\":");
        // Append typed diagnostics directly rather than allocating a JSON map
        // and formatting a temporary JSON string.
        #[expect(
            clippy::expect_used,
            reason = "typed diagnostics written to a Vec cannot fail"
        )]
        serde_json::to_writer(&mut body, &extensions).expect("response serialization");
        body.push(b'}');
        body
    }
}

#[derive(serde::Serialize)]
struct Extensions {
    post_delay_ms: u64,
    title_delay_ms: u64,
    loads: usize,
    post_keys: usize,
    title_keys: usize,
}

/// A source's simulated wait: a yield for zero, otherwise a timer.
async fn wait(ms: u64) {
    if ms == 0 {
        tokio::task::yield_now().await;
    } else {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// A response: a status class and its JSON body.
#[derive(Debug)]
pub enum Reply {
    Ok(Vec<u8>),
    /// The request or operation was invalid: 400.
    Rejected(String),
    /// Execution failed: 500.
    Failed(String),
}
