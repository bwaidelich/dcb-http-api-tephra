FROM rust:1-trixie AS build
# The build of tephra-proto needs exactly the protoc that belongs to its version
# of protobuf-codegen. See "Building" in the README.
ARG PROTOC_VERSION=36.2
RUN case "$(uname -m)" in \
      x86_64) arch=x86_64 sum=121f6c7afe1d4d0e3ea6aab9432038599250134cbf4474cb1167d2c7decd4278 ;; \
      aarch64) arch=aarch_64 sum=8b8f18bd2b30346efbc698dd5a73dd7c805f3ef8380f6dfc95c768f3f1852f6a ;; \
      *) echo "no protoc for $(uname -m)" >&2; exit 1 ;; \
    esac \
    && curl -fsSL -o /tmp/protoc.zip "https://github.com/protocolbuffers/protobuf/releases/download/v${PROTOC_VERSION}/protoc-${PROTOC_VERSION}-linux-${arch}.zip" \
    && echo "${sum}  /tmp/protoc.zip" | sha256sum -c - \
    && python3 -m zipfile -e /tmp/protoc.zip /opt/protoc \
    && chmod +x /opt/protoc/bin/protoc
ENV PROTOC=/opt/protoc/bin/protoc
# Collects the licences of the dependencies, which have to accompany the program.
ARG CARGO_ABOUT_VERSION=0.9.3
RUN case "$(uname -m)" in \
      x86_64) sum=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4 ;; \
      aarch64) sum=eb4d9ff6ebd2518152a8308729431a04b3836e71d2bd5ead7aea69f91a71162e ;; \
      *) echo "no cargo-about for $(uname -m)" >&2; exit 1 ;; \
    esac \
    && name="cargo-about-${CARGO_ABOUT_VERSION}-$(uname -m)-unknown-linux-musl" \
    && curl -fsSL -o /tmp/about.tar.gz "https://github.com/EmbarkStudios/cargo-about/releases/download/${CARGO_ABOUT_VERSION}/${name}.tar.gz" \
    && echo "${sum}  /tmp/about.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/about.tar.gz -C /usr/local/bin --strip-components=1 "${name}/cargo-about"
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release --locked
COPY LICENSE about.toml about.hbs ./
RUN mkdir /licences \
    && cp LICENSE /licences/ \
    && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /licences/rust-library.html \
    && cargo about generate --locked --fail -o /licences/dependencies.txt about.hbs

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /src/target/release/dcb-http-api-tephra /usr/local/bin/
COPY --from=build /licences /usr/share/doc/dcb-http-api-tephra
ENV DCB_HTTP_LISTEN=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["dcb-http-api-tephra"]
