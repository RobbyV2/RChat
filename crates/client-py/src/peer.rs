//! The API never places a device seed in a Python object. Pairing input is the
//! private dump supplied by a verified channel, not a public contact code.
use super::{
    Await, error, future,
    places::{Message, Place},
};
use pyo3::{exceptions::PyValueError, prelude::*};
use rchat_client::{Event, PeerOptions, Secret};
use std::sync::Arc;
use tokio::sync::Mutex;

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Identity {
    pub(crate) inner: rchat_client::Identity,
    stream: Arc<Mutex<rchat_client::PeerEvents>>,
}

pub(crate) fn options(
    slot: String,
    interface: &str,
    allowed_relays: Vec<String>,
) -> PyResult<PeerOptions> {
    let address = interface
        .parse()
        .map_err(|_| PyValueError::new_err("Expected a local IP address"))?;
    let mut options = PeerOptions::new(slot, address);
    options.allowed_relays = allowed_relays;
    Ok(options)
}

impl Identity {
    pub(crate) fn new(inner: rchat_client::Identity) -> Self {
        Self {
            stream: Arc::new(Mutex::new(inner.events())),
            inner,
        }
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Identity {
    #[getter]
    fn id(&self) -> &str {
        self.inner.id()
    }
    #[getter]
    fn device_id(&self) -> &str {
        self.inner.device_id()
    }
    #[getter]
    fn card(&self) -> &str {
        self.inner.card()
    }

    /// Pin a contact's signed certificates and return the DM.
    fn add_contact<'py>(&self, py: Python<'py>, code: String) -> PyResult<Await<'py, Place>> {
        let me = self.inner.clone();
        future(py, async move {
            me.add_contact(&code).await.map(Place).map_err(error)
        })
    }
    /// Dial a saved contact by its DM's id.
    fn connect<'py>(&self, py: Python<'py>, room: String) -> PyResult<Await<'py, ()>> {
        let me = self.inner.clone();
        future(py, async move { me.connect(&room).await.map_err(error) })
    }
    fn room<'py>(&self, py: Python<'py>, id: String) -> PyResult<Await<'py, Place>> {
        let me = self.inner.clone();
        future(
            py,
            async move { me.room(&id).await.map(Place).map_err(error) },
        )
    }
    /// Redeem a server invitation and wait for membership.
    fn join<'py>(&self, py: Python<'py>, code: String) -> PyResult<Await<'py, Place>> {
        let me = self.inner.clone();
        future(
            py,
            async move { me.join(&code).await.map(Place).map_err(error) },
        )
    }
    /// Return an encrypted transfer section suitable for import_identity.
    fn export<'py>(&self, py: Python<'py>, passphrase: String) -> PyResult<Await<'py, Py<PyAny>>> {
        let me = self.inner.clone();
        let pass = Secret::new(passphrase);
        future(py, async move {
            let section = me.export(pass).await.map_err(error)?;
            Python::attach(|py| Ok(pythonize::pythonize(py, &section)?.unbind()))
        })
    }
    /// Receive a signed event and, for a new message, its typed view.
    /// This stream is independent of the Client event handlers.
    #[allow(clippy::type_complexity)]
    fn next<'py>(
        &self,
        py: Python<'py>,
    ) -> PyResult<Await<'py, Option<(Py<PyAny>, Option<Message>)>>> {
        let stream = self.stream.clone();
        future(py, async move {
            let Some(event) = stream.lock().await.next().await else {
                return Ok(None);
            };
            let Event::Peer { message, raw } = event.map_err(error)? else {
                return Ok(None);
            };
            Python::attach(|py| {
                Ok(Some((
                    pythonize::pythonize(py, &raw)?.unbind(),
                    message.map(Message),
                )))
            })
        })
    }
    fn close<'py>(&self, py: Python<'py>) -> PyResult<Await<'py, ()>> {
        let me = self.inner.clone();
        future(py, async move {
            me.close().await;
            Ok(())
        })
    }
}
