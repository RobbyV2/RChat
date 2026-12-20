//! Generate a sibling .pyi for the native extension within the Python package.
use std::{error::Error, fs, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let info = _native::stub_info()?;
    let mut stub = info.modules["rchat._native"].format_with_config(false);
    // create_exception! has no #[pyclass] metadata.
    stub.push_str("\nfrom ._api import ApiErrorBody, Reason\n\nclass ApiError(Exception):\n    status: int | None\n    body: ApiErrorBody | None\n    reason: Reason | None\n");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("python/rchat/_native.pyi");
    if std::env::args().any(|arg| arg == "--check") {
        if fs::read_to_string(path)?.replace("\r\n", "\n") != stub {
            return Err("stale _native.pyi, run cargo run -p rchat-client-py --features stubs --bin rchat-python-stubs".into());
        }
    } else {
        fs::write(path, stub)?;
    }
    Ok(())
}
