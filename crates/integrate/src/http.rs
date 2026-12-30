//! HTTP behind a trait, so the clients are tested with canned answers and
//! never reach a real service in a test.

use std::time::Duration;

use crate::tracker::{ErrorKind, TrackerError};

/// One request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// One answer, whatever its status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub trait Http {
    /// Send a request. Only a failure to get any answer is an error.
    fn send(&self, request: &Request) -> Result<Response, TrackerError>;
}

impl<H: Http + ?Sized> Http for &H {
    fn send(&self, request: &Request) -> Result<Response, TrackerError> {
        (**self).send(request)
    }
}

/// HTTP over the network, with rustls and a 60-second timeout unless given
/// another.
#[derive(Debug)]
pub struct Network {
    agent: ureq::Agent,
}

impl Default for Network {
    fn default() -> Self {
        Network::with_timeout(Duration::from_secs(60))
    }
}

impl Network {
    /// The same, giving up on an answer after `timeout`.
    pub fn with_timeout(timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .build();
        Network {
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

fn network(e: &impl std::fmt::Display) -> TrackerError {
    TrackerError::new(ErrorKind::Network, e.to_string())
}

impl Http for Network {
    fn send(&self, request: &Request) -> Result<Response, TrackerError> {
        let mut builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(&request.url);
        for (k, v) in &request.headers {
            builder = builder.header(k, v);
        }
        let req = builder
            .body(request.body.clone().unwrap_or_default())
            .map_err(|e| network(&e))?;
        let mut answer = self.agent.run(req).map_err(|e| network(&e))?;
        let headers = answer
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
            .collect();
        let status = answer.status().as_u16();
        let body = answer
            .body_mut()
            .read_to_string()
            .map_err(|e| network(&e))?;
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

/// Canned answers, in order, and every request made. For tests.
#[cfg(any(test, feature = "fake"))]
#[derive(Debug, Default)]
pub struct Canned {
    pub answers: std::cell::RefCell<std::collections::VecDeque<Response>>,
    pub sent: std::cell::RefCell<Vec<Request>>,
}

#[cfg(any(test, feature = "fake"))]
impl Canned {
    pub fn new<S: Into<String>>(answers: impl IntoIterator<Item = (u16, S)>) -> Self {
        Canned {
            answers: std::cell::RefCell::new(
                answers
                    .into_iter()
                    .map(|(status, body)| Response {
                        status,
                        headers: Vec::new(),
                        body: body.into(),
                    })
                    .collect(),
            ),
            sent: std::cell::RefCell::default(),
        }
    }
}

#[cfg(any(test, feature = "fake"))]
impl Http for Canned {
    fn send(&self, request: &Request) -> Result<Response, TrackerError> {
        self.sent.borrow_mut().push(request.clone());
        self.answers
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| TrackerError::new(ErrorKind::Network, "no canned answer left"))
    }
}
