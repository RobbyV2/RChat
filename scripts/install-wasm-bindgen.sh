#!/usr/bin/env sh
# Install the upstream release matching the workspace schema, including the browser test runner.
set -eu
version=0.2.129
target=$(rustc -vV | sed -n 's/^host: //p')
case "$target" in
  x86_64-unknown-linux-gnu) target=x86_64-unknown-linux-musl ;;
esac
case "$target" in
  aarch64-apple-darwin) digest=81d4a23d56b3c3eb8187658329116d50e0b228a93b343825fb71f70179051cd1 ;;
  aarch64-unknown-linux-gnu) digest=1797c349a0f45d30946e8986b184135e12839ab576c9a04203e85febfc5dcb35 ;;
  aarch64-unknown-linux-musl) digest=2ed4351c35dd9440308bbb02767d47ea278efe851a52465300f3c94f5b6c2a87 ;;
  riscv64gc-unknown-linux-gnu) digest=413833a52d93c207418bc4d52d72cf1e785efbffb382a127f8fb8bc0ea0ad8cd ;;
  x86_64-apple-darwin) digest=7e028879a68ec53dae14048b55cc5215f6df75b17a9c1426fac8fa086d3202fd ;;
  x86_64-pc-windows-msvc) digest=79e348c169d0c10c0b287647f1e753d0985353ca96800bc29be8f4261baf13e6 ;;
  x86_64-unknown-linux-musl) digest=82d12bb940e2d4e72e0d5605387fc1b8ca179044e012b620f0ce4e7440e8320e ;;
  *) exec cargo install wasm-bindgen-cli --version "$version" --locked ;;
esac

bin="${CARGO_HOME:-$HOME/.cargo}/bin"
ext=''
case "$target" in *-windows-*) ext=.exe ;; esac
if [ -x "$bin/wasm-bindgen$ext" ] && [ -x "$bin/wasm-bindgen-test-runner$ext" ] && [ -x "$bin/wasm2es6js$ext" ] &&
   [ "$("$bin/wasm-bindgen$ext" --version)" = "wasm-bindgen $version" ]; then
  exit 0
fi
mkdir -p "$bin"
work=$(mktemp -d "$bin/.wasm-bindgen.XXXXXX")
trap 'rm -rf "$work"' EXIT
archive="wasm-bindgen-$version-$target"
curl --fail --silent --show-error --location --retry 3 -o "$work/tools.tgz" \
  "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$version/$archive.tar.gz"
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$work" && echo "$digest  tools.tgz" | sha256sum -c -)
else
  (cd "$work" && echo "$digest  tools.tgz" | shasum -a 256 -c -)
fi
tar -xzf "$work/tools.tgz" -C "$work"
for name in wasm-bindgen-test-runner wasm2es6js wasm-bindgen; do
  chmod 755 "$work/$archive/$name$ext"
  mv -f "$work/$archive/$name$ext" "$bin/$name$ext"
done
"$bin/wasm-bindgen$ext" --version
