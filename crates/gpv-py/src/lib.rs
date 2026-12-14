//! Native Python binding of GP-V (AAPI08, slice S3.8): the module
//! `gpv._gpv`, wrapped by the pure-Python package `gpv`
//! (`python/gpv/__init__.py`). It calls the same host layer as the C ABI
//! (`gpv_ffi::host`): same registry, same status codes, same JSON. The
//! interpreter lock is released while the engine works, so Python
//! threads query in parallel.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpv::host::{self, Fail, Handle, code};
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

pyo3::create_exception!(
    _gpv,
    GpvError,
    PyException,
    "GP-V failure: (code, message)."
);

fn export_err(e: gpv_export::Error) -> PyErr {
    let c = match e.1 {
        gpv_export::Kind::Invalid => code::INVALID,
        gpv_export::Kind::Cancelled => code::CANCELLED,
        gpv_export::Kind::Internal => code::IO,
        gpv_export::Kind::TooLarge => code::BUDGET,
    };
    err(Fail::new(c, e.0))
}

fn err(f: Fail) -> PyErr {
    GpvError::new_err((f.code, f.message))
}

/// Cancellation flag: `set()` from any thread stops the queries given it.
#[pyclass(frozen, module = "gpv._gpv")]
struct Cancel(Arc<AtomicBool>);

#[pymethods]
impl Cancel {
    #[new]
    fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// Raises the flag.
    fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Lowers the flag, to reuse it.
    fn reset(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    /// Whether the flag is raised.
    #[getter]
    fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// An open base. Results are JSON text; `gpv.Base` decodes them.
#[pyclass(frozen, module = "gpv._gpv")]
struct Base {
    handle: Mutex<Option<Arc<Handle>>>,
}

impl Base {
    fn get(&self) -> PyResult<Arc<Handle>> {
        self.handle
            .lock()
            .map_err(|_| err(Fail::new(code::PANIC, "handle poisoned")))?
            .clone()
            .ok_or_else(|| err(Fail::new(code::INVALID, "base closed")))
    }
}

#[pymethods]
impl Base {
    #[new]
    #[pyo3(signature = (path, write = false))]
    fn new(py: Python<'_>, path: String, write: bool) -> PyResult<Self> {
        let h = py.detach(|| Handle::open(&path, write)).map_err(err)?;
        Ok(Self {
            handle: Mutex::new(Some(Arc::new(h))),
        })
    }

    /// Closes the handle; calls still running finish first.
    fn close(&self) -> PyResult<()> {
        let h = self
            .handle
            .lock()
            .map_err(|_| err(Fail::new(code::PANIC, "handle poisoned")))?
            .take();
        drop(h);
        Ok(())
    }

    /// Whether this handle is the writer.
    #[getter]
    fn writer(&self) -> PyResult<bool> {
        Ok(self.get()?.is_writer())
    }

    /// Whether the handle is closed.
    #[getter]
    fn closed(&self) -> bool {
        self.handle.lock().map_or(true, |h| h.is_none())
    }

    fn generation(&self, py: Python<'_>) -> PyResult<u64> {
        let h = self.get()?;
        py.detach(|| h.generation()).map_err(err)
    }

    fn stat(&self, py: Python<'_>) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.stat().map(|v| v.to_string())).map_err(err)
    }

    fn content(&self, py: Python<'_>) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.content().map(|v| v.to_string()))
            .map_err(err)
    }

    fn verify(&self, py: Python<'_>) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.verify().map(|v| v.to_string())).map_err(err)
    }

    fn backup(&self, py: Python<'_>, dest: String) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.backup(&dest).map(|v| v.to_string()))
            .map_err(err)
    }

    #[pyo3(signature = (data, options = None))]
    fn import_bytes(
        &self,
        py: Python<'_>,
        data: &[u8],
        options: Option<String>,
    ) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.import(data, options.as_deref()).map(|v| v.to_string()))
            .map_err(err)
    }

    #[pyo3(signature = (path, options = None))]
    fn import_file(
        &self,
        py: Python<'_>,
        path: String,
        options: Option<String>,
    ) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| {
            h.import_file(&path, options.as_deref())
                .map(|v| v.to_string())
        })
        .map_err(err)
    }

    #[pyo3(signature = (text, options = None, cancel = None))]
    fn query(
        &self,
        py: Python<'_>,
        text: String,
        options: Option<String>,
        cancel: Option<&Cancel>,
    ) -> PyResult<String> {
        let h = self.get()?;
        let flag = cancel.map(|c| Arc::clone(&c.0));
        py.detach(|| h.query(&text, options.as_deref(), flag))
            .map_err(err)
    }

    /// Arrow IPC stream (or Parquet bytes) of the `games` or `moves`
    /// table for the games `query` selects (K29).
    #[pyo3(signature = (query, table, parquet = false))]
    fn export<'py>(
        &self,
        py: Python<'py>,
        query: String,
        table: String,
        parquet: bool,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let h = self.get()?;
        let t = gpv_export::Table::parse(&table).map_err(export_err)?;
        let bytes = py
            .detach(|| {
                h.with_base(|b| {
                    if parquet {
                        gpv_export::parquet_bytes(b, &query, t, None, None)
                    } else {
                        gpv_export::arrow_stream(b, &query, t, None, None)
                    }
                })
            })
            .map_err(err)?
            .map_err(export_err)?
            .0;
        Ok(PyBytes::new(py, &bytes))
    }

    fn game<'py>(&self, py: Python<'py>, version: u64) -> PyResult<Bound<'py, PyBytes>> {
        let h = self.get()?;
        let bytes = py.detach(|| h.game(version)).map_err(err)?;
        Ok(PyBytes::new(py, &bytes))
    }

    fn curate(
        &self,
        py: Python<'_>,
        expected: u64,
        op: String,
        author: String,
        reason: String,
    ) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| {
            h.curate(expected, &op, &author, &reason)
                .map(|v| v.to_string())
        })
        .map_err(err)
    }

    #[pyo3(signature = (dest, options = None))]
    fn package(&self, py: Python<'_>, dest: String, options: Option<String>) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.package(&dest, options.as_deref()).map(|v| v.to_string()))
            .map_err(err)
    }

    #[pyo3(signature = (source, dest, options = None))]
    fn delta(
        &self,
        py: Python<'_>,
        source: String,
        dest: String,
        options: Option<String>,
    ) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| {
            h.delta(&source, &dest, options.as_deref())
                .map(|v| v.to_string())
        })
        .map_err(err)
    }

    fn apply_delta(&self, py: Python<'_>, delta: String, trusted_hex: String) -> PyResult<String> {
        let h = self.get()?;
        py.detach(|| h.apply_delta(&delta, &trusted_hex).map(|v| v.to_string()))
            .map_err(err)
    }
}

/// Creates an empty base in directory `path`.
#[pyfunction]
fn create(py: Python<'_>, path: String) -> PyResult<()> {
    py.detach(|| host::create(&path)).map_err(err)
}

/// Unpacks a portable package into the new directory `dest`.
#[pyfunction]
fn unpack(py: Python<'_>, package: String, dest: String) -> PyResult<()> {
    py.detach(|| host::unpack(&package, &dest)).map_err(err)
}

/// VQL described, as JSON.
#[pyfunction]
fn language() -> String {
    host::language().to_string()
}

/// ABI version of the library, `major << 16 | minor`.
#[pyfunction]
fn abi_version() -> u32 {
    gpv::gpv_abi_version()
}

/// Format version written, `major << 16 | minor`.
#[pyfunction]
fn format_version() -> u32 {
    gpv::gpv_format_version()
}

#[pymodule]
fn _gpv(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("GpvError", m.py().get_type::<GpvError>())?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_class::<Base>()?;
    m.add_class::<Cancel>()?;
    m.add_function(wrap_pyfunction!(create, m)?)?;
    m.add_function(wrap_pyfunction!(unpack, m)?)?;
    m.add_function(wrap_pyfunction!(language, m)?)?;
    m.add_function(wrap_pyfunction!(abi_version, m)?)?;
    m.add_function(wrap_pyfunction!(format_version, m)?)?;
    Ok(())
}
