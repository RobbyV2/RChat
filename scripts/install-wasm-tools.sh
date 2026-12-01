#!/usr/bin/env sh
# Install the two upstream tools used by local, CI and container builds.
set -eu
pack_version=0.15.1
bindgen_version=0.2.129
host=$(rustc -vV | sed -n 's/^host: //p')
bin="${CARGO_HOME:-$HOME/.cargo}/bin"
ext=''
case "$host" in *-windows-*) ext=.exe ;; esac
mkdir -p "$bin"

install_source() {
  cargo install "$1" --version "$2" --locked --force --root "${bin%/bin}"
}

# Each release ships a directory named for its archive. Install the main binary last
# so an interruption while replacing the test runner is retried on the next install.
install_archive() (
  project=$1 tag=$2 target=$3 digest=$4 asset=$5
  shift 5
  archive="$project-$tag-$target"
  work=$(mktemp -d "$bin/.$project.XXXXXX")
  trap 'rm -rf "$work"' EXIT
  download() {
    curl --fail --silent --show-error --location --retry 3 --retry-all-errors \
      --header 'Cache-Control: no-cache' --connect-timeout 20 --max-time 180 -o "$work/tools.tgz" "$@"
  }
  # Release redirects point to short-lived signed URLs. Request a fresh redirect for this install.
  request_id="$(date +%s)-${work##*.}"
  if ! download "https://github.com/wasm-bindgen/$project/releases/download/$tag/$archive.tar.gz?request=$request_id"; then
    echo "Could not download $archive. Trying its GitHub release asset." >&2
    download --header 'Accept: application/octet-stream' \
      "https://api.github.com/repos/wasm-bindgen/$project/releases/assets/$asset?request=$request_id"
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$work" && echo "$digest  tools.tgz" | sha256sum -c -)
  else
    (cd "$work" && echo "$digest  tools.tgz" | shasum -a 256 -c -)
  fi
  (cd "$work" && tar -xzf tools.tgz)
  for name do
    chmod 755 "$work/$archive/$name$ext"
    mv -f "$work/$archive/$name$ext" "$bin/$name$ext"
  done
)

install_pack() {
  if [ -x "$bin/wasm-pack$ext" ] && [ "$("$bin/wasm-pack$ext" --version)" = "wasm-pack $pack_version" ]; then
    return
  fi
  case "$host" in
    *-unknown-linux-gnu) target="${host%-gnu}-musl" ;;
    *) target=$host ;;
  esac
  case "$target" in
    aarch64-apple-darwin) asset=691077688 digest=bcaf2a418ae39c874b072ea122fec58e11970862cbd8fd4eca2f00a17f76c536 ;;
    aarch64-pc-windows-msvc) asset=691077542 digest=ea0d7da57b84fe256885ae0ee9d29f510303c9abc0c8253aa2d7dfbad49dbec8 ;;
    aarch64-unknown-linux-musl) asset=691077493 digest=7004853c7925ae1984033b5f25866ec604bbc921ef956d5e6c5595bc5af6d30c ;;
    x86_64-apple-darwin) asset=691077649 digest=9387715ad345a1fe58751d60c80f49d9139957540728bafd0668d005a37cef62 ;;
    x86_64-pc-windows-msvc) asset=691077516 digest=80afe1f95aaa3f7442917c4457c8316bd1a383c1f27eb0e40601ff3ee3217583 ;;
    x86_64-unknown-linux-musl) asset=691077448 digest=410101009739b9d01c7d5affaaad6e9c9a24b4cba6791a4805db8e89b9bf7af2 ;;
    *) install_source wasm-pack "$pack_version"; return ;;
  esac
  install_archive wasm-pack "v$pack_version" "$target" "$digest" "$asset" wasm-pack
  "$bin/wasm-pack$ext" --version
}

install_bindgen() {
  if [ -x "$bin/wasm-bindgen$ext" ] && [ -x "$bin/wasm-bindgen-test-runner$ext" ] && [ -x "$bin/wasm2es6js$ext" ] &&
     [ "$("$bin/wasm-bindgen$ext" --version)" = "wasm-bindgen $bindgen_version" ]; then
    return
  fi
  case "$host" in
    x86_64-unknown-linux-gnu) target=x86_64-unknown-linux-musl ;;
    *) target=$host ;;
  esac
  case "$target" in
    aarch64-apple-darwin) asset=587769526 digest=81d4a23d56b3c3eb8187658329116d50e0b228a93b343825fb71f70179051cd1 ;;
    aarch64-unknown-linux-gnu) asset=587769532 digest=1797c349a0f45d30946e8986b184135e12839ab576c9a04203e85febfc5dcb35 ;;
    aarch64-unknown-linux-musl) asset=587769523 digest=2ed4351c35dd9440308bbb02767d47ea278efe851a52465300f3c94f5b6c2a87 ;;
    riscv64gc-unknown-linux-gnu) asset=587769519 digest=413833a52d93c207418bc4d52d72cf1e785efbffb382a127f8fb8bc0ea0ad8cd ;;
    x86_64-apple-darwin) asset=587769520 digest=7e028879a68ec53dae14048b55cc5215f6df75b17a9c1426fac8fa086d3202fd ;;
    x86_64-pc-windows-msvc) asset=587769522 digest=79e348c169d0c10c0b287647f1e753d0985353ca96800bc29be8f4261baf13e6 ;;
    x86_64-unknown-linux-musl) asset=587769529 digest=82d12bb940e2d4e72e0d5605387fc1b8ca179044e012b620f0ce4e7440e8320e ;;
    *) install_source wasm-bindgen-cli "$bindgen_version"; return ;;
  esac
  install_archive wasm-bindgen "$bindgen_version" "$target" "$digest" "$asset" wasm-bindgen-test-runner wasm2es6js wasm-bindgen
  "$bin/wasm-bindgen$ext" --version
}

install_pack
install_bindgen
