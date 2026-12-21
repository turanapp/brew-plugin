# Homebrew for Turan

Official Turan plugin for listing, installing, upgrading and uninstalling Homebrew
formulae and casks. Uses Turan's native search, compact scope selector, package
details and confirmation forms, with the host's glass appearance and keyboard navigation.

## Requirements

- macOS and Turan with plugin API v1 native search screens.
- An existing [Homebrew](https://brew.sh/) installation in `/opt/homebrew/bin`,
  `/usr/local/bin`, or the application's inherited PATH.
- No Python, Node or third-party runtime is required to run the packaged plugin.

When Homebrew is missing, the plugin shows a warning with **Open brew.sh** and
**Check again** actions. It never installs Homebrew itself.

## Use

Enable **Homebrew** in Turan's plugin settings, then select **Homebrew Packages**
or type `brew` and open the result.

- **Installed** lists formulae and casks with installed versions and available-update
  indicators reported by Homebrew. Enter a query and press Enter/Search to filter.
  Use **Next packages** for inventories larger than 48 packages.
- Choose **Find formulae** or **Find casks**, enter a package name and submit to
  search Homebrew. Searches never install or modify packages.
- Select a package for its description, current version and installed status.
  Select **Install**, **Upgrade** or **Uninstall**, enable the confirmation switch,
  then submit. Homebrew resolves dependencies and retains its usual safeguards;
  uninstall does not use force, zap or ignore-dependencies flags.
- The result shows Homebrew's output or error. **Refresh installed packages**
  reloads the inventory. Escape/Back navigates through Turan's native screens.

Homebrew auto-update is disabled for plugin commands so browsing stays predictable.
Update Homebrew's definitions in Terminal with `brew update` when needed. This
plugin changes only explicitly selected packages, while Homebrew may also adjust
dependencies and perform its normal cleanup.

## Operation limits

Commands run without a shell, interactive input or privilege escalation. Install,
upgrade and uninstall run inside the current Turan request, never as detached
background jobs. Turan API v1 caps a request at 120 seconds; this plugin stops a
mutation after 100 seconds and reads after 30 seconds, leaving time for error output.
Long source builds and packages requiring administrator prompts should be managed
in Terminal. Timeout/cancellation can leave partial changes; refresh the inventory
and check Homebrew before retrying. Completed effects are not rolled back.

## Build and test

Rust stable and Python 3 (only for release packaging) are needed for development.

```sh
cargo test --locked
./build.sh
```

The package is written to `target/plugin-packages/brew/`. Copy that complete folder
to `~/Library/Application Support/Turan/plugins/`, reload local plugins and enable
Homebrew. Tests use a fake executable and never modify your real Homebrew packages.

Release assets are created under `target/release-assets/`: the architecture ZIP
and `turan-release.json`. Publish them together as `v0.1.0` in
`turanapp/brew-plugin`. Build each architecture on a corresponding Mac and merge
the metadata target maps when publishing both. Keep the official registry entry
unavailable until a compatible stable release has been published and verified.

Homebrew is a third-party project; this is an official **Turan** plugin, not an
endorsement by Homebrew. CLI behavior follows the [Homebrew manual](https://docs.brew.sh/Manpage)
and [JSON inventory documentation](https://docs.brew.sh/Querying-Brew).

MIT licensed; see LICENSE.
