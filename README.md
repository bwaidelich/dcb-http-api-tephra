# DCB HTTP API for Tephra

A gateway that offers the [DCB HTTP API](https://github.com/dcb-events/dcb-http-api) in front of [Tephra](https://tephra.tqwewe.com).

> **Draft.** It implements version 0.1 of the specification, which may still change.

## Quick start

```bash
docker run --rm -d -p 127.0.0.1:9000:9000 git.tqwewe.com/tephra/tephra:latest
cargo run --release -- --allow-append
```

[Building](#building) needs a certain version of `protoc`. The gateway listens on `http://127.0.0.1:8080`:

```bash
curl http://127.0.0.1:8080/append --json '{"events": [{"type": "CourseDefined", "tags": ["course:c1"], "data": "{}"}]}'
curl http://127.0.0.1:8080/read --json '{"backwards": true, "limit": 10}'
```

Without `--allow-append` the gateway only reads.

## Options

| Option | Environment variable | Default | |
| --- | --- | --- | --- |
| `--tephra` | `DCB_HTTP_TEPHRA` | `127.0.0.1:9000` | Where Tephra listens |
| `--tephra-token` | `DCB_HTTP_TEPHRA_TOKEN` | | Token that Tephra asks for. Prefer the variable. |
| `--tephra-tls` | `DCB_HTTP_TEPHRA_TLS` | off | Connect to Tephra with TLS |
| `--tephra-ca` | `DCB_HTTP_TEPHRA_CA` | those the system trusts | PEM file of the authority that signed Tephra's certificate. Implies TLS. |
| `--tephra-timeout` | `DCB_HTTP_TEPHRA_TIMEOUT` | `10` | Seconds to wait for an answer of Tephra |

The [options of every gateway](https://github.com/dcb-events/dcb-http-api/tree/main/gateway#options-of-every-gateway) apply, too, such as `--listen` and `--token`.

## Security

The API exposes every event. Before you listen on anything but the loopback interface, set a token and put a reverse proxy with TLS in front, because the gateway itself speaks plain HTTP only.

## What Tephra can and cannot do

An event of Tephra is a type, tags and bytes. The gateway refuses what does not fit, rather than drop it:

- **`id` and `metadata`** are rejected with `501`, and `GET /` reports the capabilities `eventId` and `metadata` as `false`. Without ids, a repeated append cannot be recognised, so the capability `idempotentAppend` is `false`.
- **`contentType`** is rejected with `501` unless it is the default: `application/json` for text, `application/octet-stream` for binary data.
- **Tags** have to be unique within an event and not empty, otherwise the answer is `400`. They come back sorted.
- **Types and tags** can take up to 65535 bytes each, and a request up to 8 MiB. Anything larger is rejected with `413`.
- **`recordedAt`** is missing, because Tephra does not record the time.
- **A condition whose `after`** is later than the last event is rejected with `400`.
- **Subscriptions:** about 250 at a time with Tephra's default settings. Its `server.subscriptions.max_concurrent` applies to each of the four connections that the gateway uses for them.
- **Pages:** 100 events by default and at most 1000, fewer if they are large.

If the connection to Tephra is lost, running subscriptions end with an error, and the next request connects again.

## Building

The client library of Tephra generates code with `protoc`, and accepts only the version that belongs to it. With the `Cargo.lock` of this repository, that is [36.2](https://github.com/protocolbuffers/protobuf/releases/tag/v36.2). It has to be on the `PATH` or named by `PROTOC`. An update of `tephra-client` or `protobuf` can require another version, which then has to change in the `Dockerfile` and in `.github/workflows/ci.yml`, too.

## Docker

Every [release](https://github.com/bwaidelich/dcb-http-api-tephra/releases) is published as an image for x86-64 and ARM:

```bash
docker run --rm -p 127.0.0.1:8080:8080 -e DCB_HTTP_TEPHRA=host.docker.internal:9000 ghcr.io/bwaidelich/dcb-http-api-tephra
```

On Linux, add `--add-host host.docker.internal:host-gateway` and let Tephra listen on an address the container can reach.

To build it yourself, without `protoc` on your machine, run `docker build -t dcb-http-api-tephra .`. The licences of everything in the image are in `/usr/share/doc/dcb-http-api-tephra`.

## Development

The conformance tests of the specification cover the gateway. Run them against a store whose events do not matter:

```bash
cargo run -- --allow-append &
node ../dcb-http-api/conformance/src/cli.js http://127.0.0.1:8080
```

The CI runs them against the Docker image, at the commit of the specification that `.github/workflows/ci.yml` names.

To release a version, set it in `Cargo.toml` and `Cargo.lock`, and publish a GitHub release with the tag `v` and that version, such as `v0.1.0`. A workflow then builds the image.

## Licence

[MIT](LICENSE)
