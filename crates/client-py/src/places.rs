//! Python keeps the same client, cache and policy as each Rust value.
use super::{Await, error, future};
use pyo3::prelude::*;
use rchat_client::PlaceKind;

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Place(pub(crate) rchat_client::Place);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Place {
    #[getter]
    fn id(&self) -> &str {
        self.0.id()
    }

    #[getter]
    fn name(&self) -> &str {
        self.0.name()
    }

    #[getter]
    fn kind(&self) -> &'static str {
        match self.0.kind() {
            PlaceKind::Server => "server",
            PlaceKind::Dm => "dm",
            PlaceKind::Room => "room",
            PlaceKind::PeerDm => "p2p_dm",
        }
    }

    #[getter]
    fn channels(&self) -> Vec<Channel> {
        self.0.channels().into_iter().map(Channel).collect()
    }

    /// Fetch one page of members and the cursor for the next page, if any.
    #[pyo3(signature = (cursor=None))]
    fn members<'py>(
        &self,
        py: Python<'py>,
        cursor: Option<String>,
    ) -> PyResult<Await<'py, (Vec<Member>, Option<String>)>> {
        let place = self.0.clone();
        future(py, async move {
            let page = place.members(cursor).await.map_err(error)?;
            Ok((
                page.value.into_iter().map(Member).collect(),
                page.next_cursor,
            ))
        })
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Channel(rchat_client::Channel);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Channel {
    #[getter]
    fn id(&self) -> &str {
        self.0.id()
    }

    #[getter]
    fn name(&self) -> &str {
        self.0.name()
    }

    #[getter]
    fn place(&self) -> Place {
        Place(self.0.place().clone())
    }

    fn send<'py>(&self, py: Python<'py>, content: String) -> PyResult<Await<'py, Message>> {
        let channel = self.0.clone();
        future(py, async move {
            channel.send(&content).await.map(Message).map_err(error)
        })
    }

    /// Stage a file and send it in a signed direct message.
    fn send_file<'py>(
        &self,
        py: Python<'py>,
        content: String,
        name: String,
        data: Vec<u8>,
    ) -> PyResult<Await<'py, Message>> {
        let channel = self.0.clone();
        future(py, async move {
            channel
                .send_file(&content, &name, data)
                .await
                .map(Message)
                .map_err(error)
        })
    }

    #[pyo3(signature = (before=None))]
    fn history<'py>(
        &self,
        py: Python<'py>,
        before: Option<i64>,
    ) -> PyResult<Await<'py, Vec<Message>>> {
        let channel = self.0.clone();
        future(py, async move {
            Ok(channel
                .history(before)
                .await
                .map_err(error)?
                .into_iter()
                .map(Message)
                .collect())
        })
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Message(pub(crate) rchat_client::Message);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Message {
    #[getter]
    fn id(&self) -> &str {
        self.0.id()
    }

    #[getter]
    fn content(&self) -> &str {
        self.0.content()
    }

    #[getter]
    fn author(&self) -> Author {
        Author(self.0.author().clone())
    }

    #[getter]
    fn channel(&self) -> Channel {
        Channel(self.0.channel().clone())
    }

    #[getter]
    fn place(&self) -> Place {
        Place(self.0.channel().place().clone())
    }

    #[getter]
    fn catch_up(&self) -> bool {
        self.0.catch_up()
    }

    #[getter]
    fn mentions(&self) -> Vec<String> {
        self.0.mentions()
    }

    #[getter]
    fn raw(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if let Some(peer) = self.0.peer_raw() {
            return Ok(pythonize::pythonize(py, peer)?.unbind());
        }
        Ok(pythonize::pythonize(py, &self.0.raw())?.unbind())
    }

    #[getter]
    fn before(&self) -> i64 {
        self.0.before()
    }

    fn edit<'py>(&self, py: Python<'py>, content: String) -> PyResult<Await<'py, Message>> {
        let message = self.0.clone();
        future(py, async move {
            message.edit(&content).await.map(Message).map_err(error)
        })
    }

    fn reply<'py>(&self, py: Python<'py>, content: String) -> PyResult<Await<'py, Message>> {
        let message = self.0.clone();
        future(py, async move {
            message.reply(&content).await.map(Message).map_err(error)
        })
    }

    fn thread<'py>(&self, py: Python<'py>, content: String) -> PyResult<Await<'py, Message>> {
        let message = self.0.clone();
        future(py, async move {
            message.thread(&content).await.map(Message).map_err(error)
        })
    }

    #[pyo3(signature = (before=None))]
    fn replies<'py>(
        &self,
        py: Python<'py>,
        before: Option<i64>,
    ) -> PyResult<Await<'py, Vec<Message>>> {
        let message = self.0.clone();
        future(py, async move {
            Ok(message
                .replies(before)
                .await
                .map_err(error)?
                .into_iter()
                .map(Message)
                .collect())
        })
    }

    fn delete<'py>(&self, py: Python<'py>) -> PyResult<Await<'py, ()>> {
        let message = self.0.clone();
        future(py, async move { message.delete().await.map_err(error) })
    }

    fn react<'py>(&self, py: Python<'py>, emoji: String) -> PyResult<Await<'py, ()>> {
        let message = self.0.clone();
        future(
            py,
            async move { message.react(&emoji).await.map_err(error) },
        )
    }

    fn unreact<'py>(&self, py: Python<'py>, emoji: String) -> PyResult<Await<'py, ()>> {
        let message = self.0.clone();
        future(
            py,
            async move { message.unreact(&emoji).await.map_err(error) },
        )
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Author(rchat_client::Author);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Author {
    #[getter]
    fn username(&self) -> &str {
        &self.0.username
    }
    #[getter]
    fn display_name(&self) -> &str {
        &self.0.display_name
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Member(rchat_client::Member);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Member {
    #[getter]
    fn author(&self) -> Author {
        Author(self.0.author.clone())
    }
    #[getter]
    fn online(&self) -> bool {
        self.0.online
    }
}

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[pyclass(module = "rchat._native", frozen)]
pub(crate) struct Context(pub(crate) rchat_client::Context);

#[cfg_attr(feature = "stubs", pyo3_stub_gen::derive::gen_stub_pymethods)]
#[pymethods]
impl Context {
    #[getter]
    fn message(&self) -> Message {
        Message(self.0.message.clone())
    }
    #[getter]
    fn name(&self) -> &str {
        &self.0.name
    }
    #[getter]
    fn args(&self) -> Vec<String> {
        self.0.args.clone()
    }

    fn edit<'py>(&self, py: Python<'py>, content: String) -> PyResult<Await<'py, Message>> {
        self.message().edit(py, content)
    }
    fn reply<'py>(&self, py: Python<'py>, content: String) -> PyResult<Await<'py, Message>> {
        self.message().reply(py, content)
    }
    fn delete<'py>(&self, py: Python<'py>) -> PyResult<Await<'py, ()>> {
        self.message().delete(py)
    }
}
