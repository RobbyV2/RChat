//! One Python await per Rust event. Commands use Rust's live-author check.
use super::{
    Await, error, future,
    places::{Context, Message},
};
use pyo3::prelude::*;
use rchat_client::{Commands, Event};
use std::sync::Arc;
use tokio::sync::Mutex;

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Events {
    events: Arc<Mutex<rchat_client::Events>>,
    commands: Commands,
}

impl Events {
    pub(crate) fn new(events: rchat_client::Events, prefix: String) -> Self {
        Self {
            events: Arc::new(Mutex::new(events)),
            commands: Commands::new(prefix),
        }
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Events {
    #[allow(clippy::type_complexity)]
    fn next<'py>(
        &self,
        py: Python<'py>,
    ) -> PyResult<Await<'py, Option<(String, Py<PyAny>, Option<Message>, Option<Context>)>>> {
        let events = self.events.clone();
        let commands = self.commands.clone();
        future(py, async move {
            let Some(item) = events.lock().await.next().await else {
                return Ok(None);
            };
            let item = item.map_err(error)?;
            Python::attach(|py| {
                let (name, payload, message, context) = match item {
                    Event::Ready => ("ready", py.None(), None, None),
                    Event::Disconnected { code } => (
                        "disconnected",
                        code.into_pyobject(py)?.into_any().unbind(),
                        None,
                        None,
                    ),
                    Event::Resumed { gap } => (
                        "resumed",
                        gap.as_secs_f64().into_pyobject(py)?.into_any().unbind(),
                        None,
                        None,
                    ),
                    Event::Message { raw, message } => {
                        let context = commands.parse(&message).map(Context);
                        (
                            "message",
                            pythonize::pythonize(py, &raw)?.unbind(),
                            Some(Message(message)),
                            context,
                        )
                    }
                    Event::Peer { raw, message } => {
                        let context = message
                            .as_ref()
                            .and_then(|m| commands.parse(m))
                            .map(Context);
                        (
                            "peer",
                            pythonize::pythonize(py, &raw)?.unbind(),
                            message.map(Message),
                            context,
                        )
                    }
                    Event::Raw(raw) => {
                        ("raw", pythonize::pythonize(py, &raw)?.unbind(), None, None)
                    }
                };
                Ok(Some((name.to_owned(), payload, message, context)))
            })
        })
    }
}
