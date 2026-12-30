# Gausswerk

A modular toolbox for viewing, cleaning up and editing Gaussian splats, with ordinary
meshes alongside them. Runs on Windows, macOS (Apple silicon) and Linux, and in the browser.

**[Try it in the browser](https://mistale.github.io/gausswerk/)** ·
**[Download the latest release](https://github.com/Mistale/gausswerk/releases/latest)** ·
[Watch the video](https://youtu.be/MTx8Psz9_tk) (1 min) ·
[Features](docs/features.md) · [Write a plugin](docs/plugins.md) · [Contribute](CONTRIBUTING.md)

![Gausswerk with a scan of a backpack on a wooden deck: the debris around the deck is selected, ready to delete](docs/images/app.webp)

> Gausswerk is at 0.x and changing quickly. Files and projects from one release open in
> the next, but the plugin API may change between minor releases (each change is listed in
> [CHANGELOG.md](CHANGELOG.md)).

## What you can do with it

```mermaid
flowchart LR
    open(Open<br>a scan) --> setup(Set up<br>level, scale, align)
    setup --> clean(Clean up<br>select, crop, delete)
    clean --> edit(Edit<br>move, bend, paint)
    edit --> process(Process<br>decimate, fill, mesh)
    process --> out(Export<br>splats, meshes, video)
```

- **[Select](docs/features.md#select)** by box, brush or lasso, by color, or a whole floater at once.
- **[Clean up](docs/features.md#clean-up)** with crop volumes, hole filling, and decimation that keeps the look.
- **[Transform](docs/features.md#transform)** a selection or a layer: move, bend, level, or align one scan to another.
- **[Paint](docs/features.md#color)** over color and blemishes.
- **[Measure](docs/features.md#measure)**, and give the scene its real-world scale.
- **[Convert](docs/features.md#create)** splats to a mesh, or a lit mesh to splats.
- **[Render](docs/features.md#output)** images, and videos along a camera path.
- **[Open and save](docs/features.md#file-formats)** PLY, SPZ, SOG, `.splat`, glTF and more.
- **[Extend it](#extend-it)** with plugins, which Help → Plugins installs.

The scan above, before and after cleaning it up:

| Before | After |
|---|---|
| ![The backpack behind floating debris, with a smeared background](docs/images/before.webp) | ![The same view with only the backpack and the boards around it](docs/images/after.webp) |

Another way to do it, in half a minute: separate the bag from the deck, and delete the rest.

[![Video: the backpack selected with the Separate tool, on YouTube](docs/images/video.webp)](https://youtu.be/GtXH_byb0iA)

Every edit can be undone. [docs/features.md](docs/features.md) has each tool and command.
The docs here follow `main`, which can be ahead of the latest release. To read a release's own,
pick its tag in GitHub's branch menu.

## Download

To try it without a download, open **[the web app](https://mistale.github.io/gausswerk/)** in a browser
with WebGPU, such as Chrome or Edge. Your files stay on your computer: nothing is uploaded. For big
scans, take the desktop app, as a browser gives a page 4 GB of memory at most.

| | [Latest release](https://github.com/Mistale/gausswerk/releases/latest) |
|---|---|
| Windows | `gausswerk-vX.Y.Z-windows-x64.zip` |
| macOS (Apple silicon) | `gausswerk-vX.Y.Z-macos-arm64.zip` |
| Linux | `gausswerk-vX.Y.Z-linux-x64.tar.gz` |
| Web, to host yourself | `gausswerk-vX.Y.Z-web.zip` |

There's nothing to install: unpack the archive and run the app. It needs a GPU with Vulkan,
DirectX 12 or Metal. The desktop packages also hold `gwcli`, the command line.

From 0.9.0 on, each package is signed as built from this repository by its release workflow, which
GitHub's [command line](https://cli.github.com) checks:
`gh attestation verify <package> --repo Mistale/gausswerk`.

<details>
<summary><b>Windows:</b> opening it the first time</summary>

The app isn't signed with a Windows certificate, so SmartScreen may stop it the first time.
Choose More info → Run anyway.

</details>

<details>
<summary><b>macOS:</b> opening it the first time</summary>

The app isn't signed by an Apple developer account, so macOS stops it the first time. Open it
once, then choose Open Anyway in System Settings → Privacy & Security. On macOS 14 and
earlier, Control-click the app and choose Open.

</details>

<details>
<summary><b>Web:</b> hosting it</summary>

Put the files on any static web server. The browser needs WebGPU. Browsers let the app
use several threads only on a page isolated from other sites, over https or on localhost, so have
the server send these headers:

```
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

A host that can't send them, such as GitHub Pages, works too: a service worker adds them, after
one reload.

</details>

<details>
<summary><b>Web:</b> slow on a Windows laptop with two GPUs</summary>

Chrome runs on the slower, integrated GPU there, whichever one the app asks for. In Windows'
Settings → System → Display → Graphics, add Chrome and set it to High performance, then close it
completely and open it again.

</details>

## First steps

1. Drop a scan on the window, or choose Open a File…. No scan at hand? Try
   [this backpack](https://github.com/Mistale/gausswerk/releases/download/samples/backpack.sog)
   (17 MB, free to use under CC0), the one in the video.
2. Look around: middle drag orbits (or Alt + left drag), the wheel zooms, and right drag flies,
   with WASD to move.
3. Press **Ctrl+K** to find any tool or command by name (**Ctrl+Shift+P** in the browser), or **F1**
   for every control.

## Command line

```sh
gwcli info scan.ply
gwcli run scan.ply --command "decimate keep=count count=1M refine=false" --sh 1 -o scan.sog
gwcli commands      # what --command and recipe files take
gwcli --help
```

## Building from source

Built with Rust, [wgpu](https://wgpu.rs) and [egui](https://github.com/emilk/egui). With
[rustup](https://rustup.rs) installed, `cargo` fetches the right toolchain by itself. Linux needs
[a few system libraries](CONTRIBUTING.md#setting-up) first.

```sh
cargo run                                   # the app
cargo run -p gw-cli --release -- --help     # gwcli
```

Web (requires [trunk](https://github.com/trunk-rs/trunk)). The command installs the nightly toolchain it
needs the first time:

```sh
cargo xtask web serve --open
```

## How it's built

Every tool, panel and format is a plugin on one public API, around a document that knows
nothing of windows or GPUs. An arrow means "depends on":

```mermaid
flowchart TD
    app["gausswerk<br>the app"]
    cli["gw-cli<br>the command line"]
    plugins["plugins/*<br>the built-in features"]
    wasm["gw-plugin-wasm<br>runs sandboxed plugins"]
    api["gw-plugin-api<br>what a plugin can do"]
    render["gw-render<br>draws with wgpu"]
    io["gw-io<br>file formats"]
    core["gw-core<br>the document and its edits"]

    app --> plugins & wasm & render
    cli --> plugins
    plugins --> api & io
    wasm --> api
    api --> core
    render --> core
    io --> core
```

[docs/architecture.md](docs/architecture.md) has all the crates, and what happens when you edit.

## Extend it

| You want to | Start from |
|---|---|
| Make a plugin others can install | [plugins/starter](plugins/starter) (Rust), [plugins/wasm-go](plugins/wasm-go) (Go) or [plugins/wasm-js](plugins/wasm-js) (TypeScript), and [Sandboxed plugins](docs/plugins/first-plugin.md) in the plugin guide |
| Add a feature to the app itself | [crates/gw-plugin-example](crates/gw-plugin-example), and [CONTRIBUTING.md](CONTRIBUTING.md) |
| Fix or improve something | [CONTRIBUTING.md](CONTRIBUTING.md) |
| Report a bug, ask or suggest something | [Issues](https://github.com/Mistale/gausswerk/issues) |
| Report a security problem | [SECURITY.md](SECURITY.md), privately |

## Acknowledgements

Gausswerk owes a lot to the projects around it:

- **[LichtFeld Studio](https://github.com/MrNeRF/LichtFeld-Studio)** and
  **[Spirula Studio](https://github.com/harry7557558/spirula-studio)** trained the author's own scans,
  which Gausswerk is developed with, and their editing tools are a large inspiration for the ones here.
  Spirula's openly written design notes also taught us about turning splats into meshes.
- **[SuperSplat](https://github.com/playcanvas/supersplat)** and
  **[splat-transform](https://github.com/playcanvas/splat-transform)** by PlayCanvas: how selecting and
  deleting splats works here, the SOG and compressed PLY formats, and the quality our export is
  measured against.
- **[Brush](https://github.com/ArthurBrussee/brush)**: an inspiration for what splats can be in Rust and
  wgpu, on the desktop and in the browser.
- **[GaussianSplats3D](https://github.com/mkkellogg/GaussianSplats3D)**: the `.ksplat` format.
- **[gsplat](https://github.com/nerfstudio-project/gsplat)**: its notes on the maths of training splats.
- **[Blender](https://www.blender.org)**: many of the keys and viewport conventions.

And to [3D Gaussian Splatting](https://repo-sam.inria.fr/fungraph/3d-gaussian-splatting/) (Kerbl et
al., 2023), which started it all.

## License

Gausswerk is licensed under the [MIT License](LICENSE). Unless you state otherwise,
any contribution you submit for inclusion is licensed under the same terms.

The licenses of the libraries it's built on are shown in the app, under Help → Licenses.
