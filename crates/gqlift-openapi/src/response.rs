//! Declared HTTP outcomes and selection after operation execution.

use gqlift::contract::OperationType;
use http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};

use crate::{Endpoint, EndpointOutput, Error, Response, ResponseBody};

pub(crate) fn describe(
    declaration: &Response,
    output_name: &str,
    headers: serde_json::Map<String, Value>,
    stream_problem_schema: Option<&Value>,
) -> Value {
    let mut response = json!({"description":declaration.description});
    if declaration.body == ResponseBody::Json {
        response["content"] = json!({"application/json":{
            "schema":{"$ref":format!("#/components/schemas/{output_name}")}
        }});
        if !declaration.examples.is_empty() {
            response["content"]["application/json"]["examples"] = json!(declaration.examples);
        }
    }
    if let ResponseBody::Stream(format) = declaration.body {
        let problem_schema = stream_problem_schema
            .expect("streaming routes supply a stream problem schema")
            .clone();
        response["content"] = json!({format.media_type(): {
            "itemSchema": {
                "type":"object", "required":["event", "data"],
                "oneOf":[
                    {"properties": {
                        "event":{"const":"next"},
                        "data":{"type":"string", "contentMediaType":"application/json",
                            "contentSchema":{"$ref":format!("#/components/schemas/{output_name}")}}
                    }},
                    {"properties": {
                        "event":{"const":"problem"},
                        "data":{"type":"string", "contentMediaType":"application/problem+json",
                            "contentSchema":problem_schema}
                    }},
                    {"properties": {
                        "event":{"const":"complete"},
                        "data":{"type":"string", "contentMediaType":"application/json", "contentSchema":{"type":"null"}}
                    }}
                ]
            }
        }});
        if !declaration.examples.is_empty() {
            response["content"][format.media_type()]["examples"] = json!(declaration.examples);
        }
    }
    response["headers"] = Value::Object(headers);
    response
}

/// A selected, validated HTTP response. Cache constraints survive bodyless outcomes.
#[derive(Debug)]
pub struct ResponseOutput {
    pub(crate) status: StatusCode,
    pub(crate) body: Vec<u8>,
    pub(crate) headers: HeaderMap,
    pub(crate) cache_policy: gqlift::CachePolicy,
}

impl ResponseOutput {
    /// Selected HTTP status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Completed response bytes; empty for a bodyless outcome.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Final response headers, including content type and cache control.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Completed cache constraints, retained independently of HTTP header encoding.
    #[must_use]
    pub fn cache_policy(&self) -> gqlift::CachePolicy {
        self.cache_policy
    }

    /// Consume the response for a transport adapter.
    #[must_use]
    pub fn into_parts(self) -> (StatusCode, HeaderMap, Vec<u8>, gqlift::CachePolicy) {
        (self.status, self.headers, self.body, self.cache_policy)
    }
}

#[bon::bon]
impl<O: OperationType> Endpoint<O> {
    /// Select a declared response after execution. A sole response is selected implicitly.
    ///
    /// Supply `.status(code)` when several responses are declared, plus dynamic
    /// `.headers(...)`, then `.call()`. Bodyless outcomes discard the encoded JSON.
    /// Header values are checked by `HeaderMap`; JSON Schema annotations are not
    /// evaluated at runtime. Undeclared application/middleware headers are allowed.
    ///
    /// # Errors
    /// Rejects ambiguous/undeclared selections, missing required headers, and attempts
    /// to replace the transport-owned content type or completed cache constraints.
    #[builder]
    pub fn respond(
        &self,
        #[builder(start_fn)] output: EndpointOutput,
        status: Option<u16>,
        request_headers: Option<&HeaderMap>,
        #[builder(default)] headers: HeaderMap,
    ) -> Result<ResponseOutput, Error> {
        self.validate_http()?;
        if self.stream_format().is_some() {
            return Err(gqlift_http_contract::Error::StreamingPolicy.into());
        }
        let cache_policy = if O::CONTRACT.kind == gqlift::operation::Kind::Mutation {
            gqlift::CachePolicy::NoStore
        } else {
            output.cache_policy
        };
        let mut headers = headers;
        let mut status = status;
        if self.conditional_get && headers.contains_key(header::ETAG) {
            return Err(Error::message(
                "ETag is owned by the conditional GET policy".into(),
            ));
        }
        if output.is_null
            && let Some(on_null) = &self.on_null
        {
            if let Some(requested) = status
                && requested != on_null.status
            {
                return Err(Error::UndeclaredResponse { status: requested });
            }
            let cache_policy = if on_null.status >= 400 {
                gqlift::CachePolicy::NoStore
            } else {
                cache_policy
            };
            self.representation_headers(&mut headers, &output.vary)?;
            transport_headers(&mut headers, ResponseBody::Empty, cache_policy)?;
            required_headers(on_null, &headers)?;
            return Ok(ResponseOutput {
                status: StatusCode::from_u16(on_null.status).expect("validated response status"),
                body: Vec::new(),
                headers,
                cache_policy,
            });
        }
        if self.conditional_get {
            if status.is_some() {
                return Err(Error::message(
                    "Conditional GET selects its HTTP status automatically".into(),
                ));
            }
            let etag = crate::conditional::etag(&output.body);
            let matched = request_headers
                .is_some_and(|request| crate::conditional::not_modified(request, &etag));
            status = Some(if matched { 304 } else { 200 });
            headers.insert(header::ETAG, etag);
        }
        self.representation_headers(&mut headers, &output.vary)?;
        let response = if self.branches.is_empty() {
            self.select_response(status)?
        } else {
            if status.is_some() {
                return Err(Error::BranchResponseSelection);
            }
            let typename = output.typename.ok_or(Error::MissingBranchTypename)?;
            let branch = self
                .branches
                .iter()
                .find(|branch| branch.type_name == typename)
                .ok_or_else(|| Error::UnknownBranch {
                    type_name: typename.to_owned(),
                })?;
            Some(&branch.response)
        };
        let status = response.map_or(304, |response| response.status);
        let cache_policy = if status >= 400 {
            gqlift::CachePolicy::NoStore
        } else {
            cache_policy
        };
        let body = response.map_or(ResponseBody::Empty, |response| response.body);
        transport_headers(&mut headers, body, cache_policy)?;
        if let Some(response) = response {
            crate::location::apply(response, &output.fields, &mut headers)?;
            required_headers(response, &headers)?;
        }
        Ok(ResponseOutput {
            status: StatusCode::from_u16(status).expect("validated response status"),
            body: if body == ResponseBody::Json {
                output.body
            } else {
                Vec::new()
            },
            headers,
            cache_policy,
        })
    }

    fn select_response(&self, status: Option<u16>) -> Result<Option<&Response>, Error> {
        match status {
            Some(304) if self.conditional_get => Ok(None),
            Some(status) => self
                .responses()
                .iter()
                .find(|response| response.status == status)
                .map(Some)
                .ok_or(Error::UndeclaredResponse { status }),
            None if self.responses().len() == 1 => Ok(Some(&self.responses()[0])),
            None => Err(Error::ResponseSelection),
        }
    }
}

fn transport_headers(
    headers: &mut HeaderMap,
    body: ResponseBody,
    cache_policy: gqlift::CachePolicy,
) -> Result<(), Error> {
    if headers.contains_key(header::CONTENT_TYPE)
        || headers.contains_key(header::CACHE_CONTROL)
        || headers.contains_key(header::CONTENT_LENGTH)
        || headers.contains_key(header::TRANSFER_ENCODING)
    {
        return Err(Error::message("Content-Type, Content-Length, Transfer-Encoding, and Cache-Control are owned by the endpoint transport".into()));
    }
    if body == ResponseBody::Json {
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
    }
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_str(&gqlift_server::http::cache_control(cache_policy))
            .expect("cache policy formats as an HTTP header"),
    );
    Ok(())
}

fn required_headers(response: &Response, headers: &HeaderMap) -> Result<(), Error> {
    for (name, definition) in &response.headers {
        if definition.get("required").and_then(Value::as_bool) == Some(true)
            && !headers.contains_key(name)
        {
            return Err(Error::MissingResponseHeader {
                status: response.status,
                name: name.clone(),
            });
        }
    }
    Ok(())
}
