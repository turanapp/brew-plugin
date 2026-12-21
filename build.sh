#!/bin/sh
set -eu
plugin_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
build_dir="$plugin_dir/target"
package_dir="$build_dir/plugin-packages/brew"
cargo build --release --locked --manifest-path "$plugin_dir/Cargo.toml" --target-dir "$build_dir"
mkdir -p "$package_dir"
install -m 755 "$build_dir/release/turan-brew" "$package_dir/turan-brew"
for name in turan-plugin.json README.md LICENSE; do
    install -m 644 "$plugin_dir/$name" "$package_dir/$name"
done
python3 "$plugin_dir/scripts/package_release.py"
