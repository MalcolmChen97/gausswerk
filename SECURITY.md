# Security

## Reporting a vulnerability

Please don't open a public issue. Report it privately, with **Report a vulnerability** on the
[Security tab](https://github.com/Mistale/gausswerk/security), and say what an attacker could do,
how to reproduce it (a file or a plugin that shows it helps) and which version you used.

Gausswerk is developed by one person in their spare time, so an answer may take some days. Fixes
come in a new release: only the [latest one](https://github.com/Mistale/gausswerk/releases/latest)
gets them.

## What counts

**Sandboxed plugins** (the `.wasm` files installed in Help → Plugins) are other people's code, and
the app is meant to contain them. These are vulnerabilities:

- a plugin that reads or writes files other than those the user picked or opened with it (and,
  with the right to, those in the opened file's folder), reaches the network, or gets at the app's
  memory beyond what the app hands it;
- one that does something its [rights](docs/plugins/sharing.md#rights), as shown to the user, don't
  say, or runs before the user has allowed it;
- one that takes the app down with it, or gets around the time and memory limits the app sets it.

**Files** may come from anyone too: a scan, mesh, project or capture that runs code, changes other
files or reaches the network when it's opened is a vulnerability. One that only crashes the app is
an ordinary [bug](https://github.com/Mistale/gausswerk/issues).

## What doesn't

- A plugin that uses a right the user gave it, such as deleting splats. Install plugins from
  people you trust, and read what they ask for.
- Plugins compiled into the app: they're part of the program, and can do all it can.
- A mesh that names its textures or materials by a path elsewhere on the disk: the app reads them
  from there, as exporters write such paths.
