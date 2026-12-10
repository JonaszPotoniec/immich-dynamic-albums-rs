FROM rust:1.100.1-alpine AS build
RUN apk add --no-cache musl-dev cmake make perl clang
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src
COPY . .
RUN touch src/main.rs && cargo build --release --locked && strip target/release/immich-dynamic-albums && mkdir -p /rootfs/tmp && chmod 1777 /rootfs/tmp

FROM scratch
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /src/target/release/immich-dynamic-albums /immich-dynamic-albums
COPY --from=build /rootfs/ /
USER 65534:65534
HEALTHCHECK --interval=5m --start-period=10m CMD ["/immich-dynamic-albums", "healthcheck"]
ENTRYPOINT ["/immich-dynamic-albums"]
