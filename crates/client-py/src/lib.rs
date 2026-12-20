//! Rust-backed Python values. Every awaitable belongs to the caller's asyncio loop.
mod api;
mod events;
mod peer;
mod places;

use pyo3::{exceptions::PyException, prelude::*};
use std::{convert::Infallible, marker::PhantomData};

pyo3::create_exception!(rchat, ApiError, PyException);

/// Keep diagnostic text safe for logs. The caller can inspect a refusal explicitly.
fn error(err: rchat_client::Error) -> PyErr {
    let exception = ApiError::new_err(err.to_string());
    Python::attach(|py| -> PyResult<()> {
        let value = exception.value(py);
        if let rchat_client::Error::Api(refusal) = err {
            value.setattr("status", refusal.api.status)?;
            value.setattr("body", pythonize::pythonize(py, &refusal.api.body)?)?;
            value.setattr(
                "reason",
                pythonize::pythonize(py, &refusal.api.body.reason)?,
            )?;
        } else {
            for name in ["status", "body", "reason"] {
                value.setattr(name, py.None())?;
            }
        }
        Ok(())
    })
    .err()
    .unwrap_or(exception)
}

// Keep the Rust result type through the conversion to asyncio.Future so that
// the generated stub describes what awaiting each method actually returns.
struct Await<'py, T>(Bound<'py, PyAny>, PhantomData<T>);

impl<'py, T> IntoPyObject<'py> for Await<'py, T> {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = Infallible;
    fn into_pyobject(self, _py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.0)
    }
}

#[cfg(feature = "stubs")]
impl<T: pyo3_stub_gen::PyStubType> pyo3_stub_gen::PyStubType for Await<'_, T> {
    fn type_output() -> pyo3_stub_gen::TypeInfo {
        let mut item = T::type_output();
        item.name = format!("typing.Awaitable[{}]", item.name);
        item.import.insert("typing".into());
        item.source_module = None;
        item
    }
}

fn future<T, F>(py: Python<'_>, future: F) -> PyResult<Await<'_, T>>
where
    F: Future<Output = PyResult<T>> + Send + 'static,
    T: for<'py> IntoPyObject<'py> + Send + 'static,
{
    Ok(Await(
        pyo3_async_runtimes::tokio::future_into_py(py, future)?,
        PhantomData,
    ))
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("ApiError", m.py().get_type::<ApiError>())?;
    m.add_class::<api::Client>()?;
    m.add_class::<events::Events>()?;
    m.add_class::<peer::Identity>()?;
    m.add_class::<places::Place>()?;
    m.add_class::<places::Channel>()?;
    m.add_class::<places::Message>()?;
    m.add_class::<places::Author>()?;
    m.add_class::<places::Member>()?;
    m.add_class::<places::Context>()?;
    Ok(())
}

#[cfg(feature = "stubs")]
pyo3_stub_gen::define_stub_info_gatherer!(stub_info);
