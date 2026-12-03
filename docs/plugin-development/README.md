# Native result formatter SDK

A formatter receives one retained page from a completed PostgreSQL editor statement and returns UTF-8 text. The desktop opens the file chooser, verifies the selected package, asks the operator to trust the executable and writes the result to a new file. Installing a package never starts its worker. The operator selects the page, reviews its columns, row count, target and destination, and starts the export.

## Build the example

Run the following commands from the repository root with Go 1.22 or later and Python 3. The example uses Go's standard library and builds independently of the desktop. The installed end user only needs the package compiled for their platform.

```sh
python3 examples/markdown-export/package.py /tmp/markdown.dsplugin
```

The packager supports `--os linux|macos|windows` and `--arch x86_64|aarch64`. Its default is the build machine's OS and architecture. It creates an unused output file. [Independent example source](../../examples/markdown-export/main.go)

## Archive and trust

Use a regular, uncompressed USTAR `.dsplugin` archive. Include `manifest.json`, `worker` and an optional `signature.json`, each once at the archive root. Paths, directories, links, extension records and additional members outside this layout fail inspection. The binary can be up to 16 MiB. An installed package occupies one of eight device-local slots. On Windows the host gives the verified executable an `.exe` suffix in the temporary execution directory.

```json
{
  "apiVersion": 1,
  "id": "org.example.markdown",
  "name": "Markdown table",
  "version": "1.0.0",
  "publisher": "DataStratum SDK example",
  "runtime": "process",
  "entrypoint": "worker",
  "os": "linux",
  "arch": "x86_64",
  "extension": "md",
  "capabilities": ["format-result-page"],
  "sha256": "<64 lowercase hex digits for the worker bytes>"
}
```

Use lowercase dot-separated identifiers, a three-part numeric version, printable ASCII display names and a short lowercase alphanumeric extension. `sha256` covers the exact executable bytes. For a signed package, sign the exact UTF-8 manifest bytes with Ed25519. Put the 32-byte raw public key in `publicKey` and the 64-byte signature in `signature`, both encoded as lowercase hexadecimal, in the signature JSON object. Replacing the manifest or executable invalidates the proof. The desktop displays the SHA-256 fingerprint of the verified key. The publisher name is supplied by the package author. Operators can compare the key fingerprint to one received directly from that publisher.

Trust applies to the SHA-256 fingerprint of the entire archive. Native code runs with the user's OS privileges. The process receives a cleared environment, separate pipes and an isolated temporary working directory. Its ordinary user privileges can still reach files and networks available to that account. The host sends only column descriptors and cells on the protocol pipe. Remove an installed version before installing another archive with its ID. Disabling or removing a formatter cancels its active export before publication.

## Process protocol 1

Exchange UTF-8 JSON-RPC 2.0 objects, one line per object with a terminating LF. A process serves one reviewed page. Flush stdout after each message. The host discards stderr and reports structured failures without exposing worker-provided text.

The host begins with the following request and waits up to four seconds for a compatible capability response.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"minVersion":1,"maxVersion":1}}
{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"capabilities":["format-result-page"]}}
```

The second request carries only the approved page. Columns preserve order and native type names. Cell kinds use the shared Rust `Value` contract. Numeric text preserves precision and scale. Bytes are arrays of unsigned integers. SQL NULL has no value field. [Cell contract](../../crates/core/src/result.rs)

```json
{"jsonrpc":"2.0","id":2,"method":"format","params":{"columns":[{"name":"amount","nativeType":"numeric"}],"rows":[[{"kind":"decimal","value":"9007199254740993.0100"}]]}}
{"jsonrpc":"2.0","method":"progress","params":{"rows":1}}
{"jsonrpc":"2.0","id":2,"result":{"rows":1,"text":"| amount |\n| --- |\n| 9007199254740993.0100 |\n"}}
```

Progress reports the cumulative number of input rows processed. Send at most 128 notifications. The final result must acknowledge exactly the number of input rows. Exit successfully and close stdout immediately after the result. On failure, send a JSON-RPC error with a negative integer code and a short message, such as `{"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"Unsupported page"}}`.

The host sends `{"jsonrpc":"2.0","method":"cancel","params":{"id":2}}` on cancellation when the pipe remains writable, then terminates the worker. A process group on Unix and a Job Object on Windows cover descendants that remain in the group. The overall protocol deadline is 20 seconds. Input is capped at 2 MiB of encoded column and row JSON, 256 columns and 1,024 rows. Output is capped at 4 MiB of decoded UTF-8 and 8 MiB plus framing for the encoded result. Existing editor page limits also apply.

Only a successful handshake, valid result and clean worker exit permit the host to publish. On Unix the host writes into a private staging directory on the destination filesystem and uses a hard link to claim the unused output name. Publication requires hard-link support and a staging directory whose permissions protect the output. On Windows the host uses the staged file and destination directory handles to rename the completed file. Both operations preserve any file already at the selected name. The host retains up to 32 run receipts in the open desktop session. The installation and enabled state survive restart.

## Reproduce verification

```sh
cargo test --locked --offline -p datastratum-plugin-host
DS_LOCAL_FORMATTER=/tmp/markdown.dsplugin cargo test --locked --offline -p datastratum-plugin-host independently_compiled_markdown_formatter -- --ignored
python3 examples/markdown-export/verify.py
```

The last check starts a disposable project-owned PostgreSQL TLS container, builds the example separately, executes one query and drives the native desktop plugin commands. It verifies the exact Markdown bytes, preserved decimal scale, NULL, empty text and binary, plus disable, repeat-start and removal behavior. The automated native command test supplies local chooser selections directly. Its result covers the worker and data path. GUI installation and platform acceptance are tracked independently.
