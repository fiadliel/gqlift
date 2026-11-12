//! Bounded JSON byte buffer and object encoding in selection order.

/// Zero-sized signal that encoding stopped; the underlying [`WriteError`] is stored in [`Buffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aborted;

/// Failure while encoding JSON into a [`Buffer`].
#[derive(Debug)]
pub enum WriteError {
    /// Encoded output exceeded the configured `max_response_bytes` limit.
    LimitExceeded,
    /// Underlying JSON serialization failure.
    Json(serde_json::Error),
}

impl From<serde_json::Error> for WriteError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// Borrowed byte buffer with an optional incremental response-size cap.
pub struct Buffer<'a> {
    bytes: &'a mut Vec<u8>,
    start: usize,
    limit: Option<usize>,
    error: Option<WriteError>,
}

impl<'a> Buffer<'a> {
    /// Wrap a buffer with no response-size limit.
    pub fn unbounded(bytes: &'a mut Vec<u8>) -> Self {
        let start = bytes.len();
        Self {
            bytes,
            start,
            limit: None,
            error: None,
        }
    }

    /// Wrap a buffer enforcing at most `limit` newly written bytes.
    pub fn bounded(bytes: &'a mut Vec<u8>, limit: usize) -> Self {
        let start = bytes.len();
        Self {
            bytes,
            start,
            limit: Some(limit),
            error: None,
        }
    }

    /// Number of bytes written into this buffer since wrapping.
    #[must_use]
    #[inline]
    pub fn written(&self) -> usize {
        self.bytes.len() - self.start
    }

    /// Record an encoding failure on this buffer and return [`Aborted`].
    pub fn fail(&mut self, error: impl Into<WriteError>) -> Aborted {
        if self.error.is_none() {
            self.error = Some(error.into());
        }
        Aborted
    }

    /// Take the recorded encoding failure, if any.
    pub fn take_error(&mut self) -> Option<WriteError> {
        self.error.take()
    }

    /// Ensure `additional` more bytes fit within the configured limit.
    ///
    /// # Errors
    /// Returns [`Aborted`] and records [`WriteError::LimitExceeded`] if writing `additional` bytes would exceed the limit.
    #[inline]
    pub fn check(&mut self, additional: usize) -> Result<(), Aborted> {
        if self.error.is_some() {
            return Err(Aborted);
        }
        if let Some(limit) = self.limit
            && self
                .written()
                .checked_add(additional)
                .is_none_or(|n| n > limit)
        {
            return Err(self.fail(WriteError::LimitExceeded));
        }
        Ok(())
    }

    /// Append a single byte, checking the limit first.
    ///
    /// # Errors
    /// Returns [`Aborted`] if the buffer would exceed the limit.
    #[inline]
    pub fn push(&mut self, byte: u8) -> Result<(), Aborted> {
        self.check(1)?;
        self.bytes.push(byte);
        Ok(())
    }

    /// Append a byte slice, checking the limit first.
    ///
    /// # Errors
    /// Returns [`Aborted`] if the buffer would exceed the limit.
    #[inline]
    pub fn extend_from_slice(&mut self, slice: &[u8]) -> Result<(), Aborted> {
        self.check(slice.len())?;
        self.bytes.extend_from_slice(slice);
        Ok(())
    }

    /// Escape a JSON string into the buffer, rejecting oversized strings before allocating.
    ///
    /// # Errors
    /// Returns [`Aborted`] if the escaped JSON string exceeds the limit.
    #[inline]
    pub fn write_str(&mut self, value: &str) -> Result<(), Aborted> {
        // Escaped JSON is always at least `value.len() + 2` bytes (quotes + payload).
        self.check(value.len().saturating_add(2))?;
        if let Some(limit) = self.limit {
            let remaining = limit - self.written();
            // Fast path when even worst-case 6x unicode escaping fits in the remaining budget.
            if value.len().saturating_mul(6).saturating_add(2) <= remaining {
                json_escape_simd::escape_into(value, self.bytes);
                return Ok(());
            }
            return self.write_str_chunked(value, limit);
        }
        json_escape_simd::escape_into(value, self.bytes);
        Ok(())
    }

    fn write_str_chunked(&mut self, mut value: &str, limit: usize) -> Result<(), Aborted> {
        const CHUNK_BYTES: usize = 512;
        self.push(b'"')?;
        let mut scratch = Vec::new();
        while !value.is_empty() {
            let remaining = limit - self.written();
            if remaining <= 1 {
                return Err(self.fail(WriteError::LimitExceeded));
            }
            let max_input = CHUNK_BYTES.min(remaining - 1);
            let mut split = value.len().min(max_input);
            while !value.is_char_boundary(split) {
                split -= 1;
            }
            if split == 0 {
                return Err(self.fail(WriteError::LimitExceeded));
            }
            let (chunk, rest) = value.split_at(split);
            scratch.clear();
            json_escape_simd::escape_into(chunk, &mut scratch);
            let inner = &scratch[1..scratch.len() - 1];
            // Reserve 1 extra byte for the closing quote before appending to `self.bytes`.
            self.check(inner.len().saturating_add(1))?;
            self.bytes.extend_from_slice(inner);
            value = rest;
        }
        self.push(b'"')
    }
}

/// Direct object encoding shared by generated root and nested object shapes.
pub struct ObjectWriter<'a, 'b> {
    output: &'a mut Buffer<'b>,
    first: bool,
}

impl<'a, 'b> ObjectWriter<'a, 'b> {
    /// Begin an object in the caller-owned buffer.
    ///
    /// Any limit overflow on the opening brace is latched in `output` and reported
    /// on the first field write or [`Self::finish`].
    pub fn new(output: &'a mut Buffer<'b>) -> Self {
        let _ = output.push(b'{');
        Self {
            output,
            first: true,
        }
    }

    /// Write one selected field in query order.
    ///
    /// # Errors
    /// Returns [`Aborted`] on a key, field, or limit encoding error.
    pub fn field(
        &mut self,
        key: &str,
        write: impl FnOnce(&mut Buffer<'b>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        if !self.first {
            self.output.push(b',')?;
        }
        self.first = false;
        self.output.write_str(key)?;
        self.output.push(b':')?;
        write(self.output)
    }

    /// Write a generated JSON field prefix followed by its value.
    ///
    /// The literal contains the quoted response name and trailing colon.
    ///
    /// # Errors
    /// Returns [`Aborted`] on a field or limit encoding error.
    #[inline]
    pub fn field_literal(
        &mut self,
        prefix: &'static [u8],
        write: impl FnOnce(&mut Buffer<'b>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        if !self.first {
            self.output.push(b',')?;
        }
        self.first = false;
        self.output.extend_from_slice(prefix)?;
        write(self.output)
    }

    /// Finish the object.
    ///
    /// # Errors
    /// Returns [`Aborted`] if the buffer limit is exceeded.
    pub fn finish(self) -> Result<(), Aborted> {
        self.output.push(b'}')
    }
}
