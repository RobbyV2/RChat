use super::{
    Await, error,
    events::Events,
    future,
    peer::{Identity, options},
    places::Place,
};
use pyo3::{exceptions::PyValueError, prelude::*, types::PyBytes};
use rchat_client::{RawBody, SecondFactor, Secret, Subscriptions, multipart};
use serde_json::Value;
use std::collections::BTreeMap;

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Client(pub(crate) rchat_client::Client);

fn json(value: &Bound<'_, PyAny>) -> PyResult<Value> {
    pythonize::depythonize(value).map_err(|_| PyValueError::new_err("Expected JSON data"))
}

type File = (String, String, Vec<u8>);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Client {
    #[new]
    #[pyo3(signature=(origin, token=None, data_dir=None, proxy=None))]
    fn new(
        origin: String,
        token: Option<String>,
        data_dir: Option<String>,
        proxy: Option<String>,
    ) -> PyResult<Self> {
        let mut builder = rchat_client::Client::builder(origin);
        if let Some(value) = token {
            builder = builder.token(Secret::new(value));
        }
        if let Some(path) = data_dir {
            builder = builder.data_dir(path);
        }
        if let Some(value) = proxy {
            builder = builder.proxy(Secret::new(value));
        }
        builder.build().map(Self).map_err(error)
    }

    #[getter]
    fn origin(&self) -> &str {
        self.0.origin()
    }

    fn paged(&self, operation: &str) -> bool {
        rchat_client::api::OPS
            .iter()
            .any(|op| op.id == operation && op.paged)
    }

    #[pyo3(signature=(operation, path, query, headers, body, kind, fields, files))]
    #[allow(clippy::too_many_arguments)]
    fn call<'py>(
        &self,
        py: Python<'py>,
        operation: String,
        path: BTreeMap<String, String>,
        query: &Bound<'py, PyAny>,
        headers: BTreeMap<String, String>,
        body: &Bound<'py, PyAny>,
        kind: &str,
        fields: Vec<(String, String)>,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> PyResult<Await<'py, (Py<PyBytes>, Option<String>)>> {
        let client = self.0.clone();
        let query = json(query)?;
        let body = match kind {
            "empty" => RawBody::Empty,
            "json" => RawBody::Json(json(body)?),
            "bytes" => RawBody::Bytes(body.extract()?),
            "png" => RawBody::Png(body.extract()?),
            "form" => RawBody::Form(fields),
            "multipart" => RawBody::Multipart(form(fields, files)),
            _ => return Err(PyValueError::new_err("Unknown request format")),
        };
        future(py, async move {
            let mut request = client
                .api()
                .call(&operation, &path, &query, body)
                .map_err(error)?;
            for (key, value) in headers {
                request = request.header(&key, Secret::new(value)).map_err(error)?;
            }
            let result = request.send().await.map_err(error)?;
            let data = Python::attach(|py| PyBytes::new(py, &result.value).unbind());
            Ok((data, result.next_cursor))
        })
    }

    fn sign_in<'py>(
        &self,
        py: Python<'py>,
        username: String,
        password: String,
        second: Py<PyAny>,
    ) -> PyResult<Await<'py, (Client, Py<PyAny>)>> {
        let client = self.0.clone();
        future(py, async move {
            let mut failed = None;
            let answer = client
                .sign_in(&username, Secret::new(password), |methods| async {
                    match second_factor(second, methods).await {
                        Ok(value) => value,
                        Err(err) => {
                            failed = Some(err);
                            None
                        }
                    }
                })
                .await;
            if let Some(err) = failed {
                return Err(err);
            }
            let signed = answer.map_err(error)?;
            let user =
                Python::attach(|py| pythonize::pythonize(py, &signed.user).map(Bound::unbind))?;
            Ok((Client(signed.client), user))
        })
    }

    fn save_session<'py>(&self, py: Python<'py>) -> PyResult<Await<'py, ()>> {
        let client = self.0.clone();
        future(
            py,
            async move { client.save_session().await.map_err(error) },
        )
    }

    fn restore_session<'py>(&self, py: Python<'py>) -> PyResult<Await<'py, Option<Client>>> {
        let client = self.0.clone();
        future(py, async move {
            client
                .restore_session()
                .await
                .map(|c| c.map(Client))
                .map_err(error)
        })
    }

    fn sign_out<'py>(&self, py: Python<'py>) -> PyResult<Await<'py, ()>> {
        let client = self.0.clone();
        future(py, async move { client.sign_out().await.map_err(error) })
    }

    fn server<'py>(&self, py: Python<'py>, name: String) -> PyResult<Await<'py, Place>> {
        let client = self.0.clone();
        future(py, async move {
            client.server(&name).await.map(Place).map_err(error)
        })
    }

    fn dm<'py>(&self, py: Python<'py>, name: String) -> PyResult<Await<'py, Place>> {
        let client = self.0.clone();
        future(py, async move {
            client.dm(&name).await.map(Place).map_err(error)
        })
    }

    fn create_identity<'py>(
        &self,
        py: Python<'py>,
        slot: String,
        interface: &str,
        relays: Vec<String>,
        name: String,
    ) -> PyResult<Await<'py, Identity>> {
        let client = self.0.clone();
        let opts = options(slot, interface, relays)?;
        future(py, async move {
            rchat_client::Identity::create(&client, opts, &name)
                .await
                .map(Identity::new)
                .map_err(error)
        })
    }
    fn open_identity<'py>(
        &self,
        py: Python<'py>,
        slot: String,
        interface: &str,
        relays: Vec<String>,
    ) -> PyResult<Await<'py, Identity>> {
        let client = self.0.clone();
        let opts = options(slot, interface, relays)?;
        future(py, async move {
            rchat_client::Identity::open(&client, opts)
                .await
                .map(Identity::new)
                .map_err(error)
        })
    }
    fn import_identity<'py>(
        &self,
        py: Python<'py>,
        slot: String,
        interface: &str,
        relays: Vec<String>,
        section: &Bound<'py, PyAny>,
        passphrase: String,
    ) -> PyResult<Await<'py, Identity>> {
        let client = self.0.clone();
        let opts = options(slot, interface, relays)?;
        let section = json(section)?;
        let pass = Secret::new(passphrase);
        future(py, async move {
            rchat_client::Identity::import(&client, opts, section, pass)
                .await
                .map(Identity::new)
                .map_err(error)
        })
    }
    fn pair_identity<'py>(
        &self,
        py: Python<'py>,
        slot: String,
        interface: &str,
        relays: Vec<String>,
        dump: Vec<u8>,
    ) -> PyResult<Await<'py, Identity>> {
        let client = self.0.clone();
        let opts = options(slot, interface, relays)?;
        let dump = Secret::new(dump);
        future(py, async move {
            rchat_client::Identity::paired(&client, opts, dump)
                .await
                .map(Identity::new)
                .map_err(error)
        })
    }

    #[pyo3(signature=(prefix,servers,watches,identity=None))]
    fn events<'py>(
        &self,
        py: Python<'py>,
        prefix: String,
        servers: Vec<String>,
        watches: Vec<(String, i64, i64)>,
        identity: Option<PyRef<'py, Identity>>,
    ) -> PyResult<Await<'py, Events>> {
        let client = self.0.clone();
        let identity = identity.map(|id| id.inner.clone());
        let mut subs = Subscriptions::default();
        for name in servers {
            subs = subs.subscribe(name);
        }
        for (name, channel, after) in watches {
            subs = subs.watch(name, channel, after);
        }
        future(py, async move {
            let mut events = client.events(subs).await.map_err(error)?;
            if let Some(identity) = identity {
                events = events.with_identity(&identity);
            }
            Ok(Events::new(events, prefix))
        })
    }
}

fn form(fields: Vec<(String, String)>, files: Vec<File>) -> multipart::Form {
    let mut data = multipart::Form::new();
    for (key, value) in fields {
        data = data.text(key, value);
    }
    for (key, name, bytes) in files {
        data = data.part(key, multipart::Part::bytes(bytes).file_name(name));
    }
    data
}

async fn second_factor(
    callback: Py<PyAny>,
    methods: Vec<String>,
) -> PyResult<Option<SecondFactor>> {
    let pending = Python::attach(|py| {
        pyo3_async_runtimes::tokio::into_future(callback.bind(py).call1((methods,))?)
    })?;
    let answer = pending.await?;
    let factor: Option<(String, bool)> = Python::attach(|py| answer.extract(py))?;
    Ok(factor.map(|(value, recovery)| {
        let value = Secret::new(value);
        if recovery {
            SecondFactor::RecoveryCode(value)
        } else {
            SecondFactor::Code(value)
        }
    }))
}
