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
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /src/target/release/dcb-http-api-tephra /usr/local/bin/
ENV DCB_HTTP_LISTEN=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["dcb-http-api-tephra"]
