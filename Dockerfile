FROM rust:1.100-slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p barid-server && cp target/release/barid /barid

FROM debian:bookworm-slim
# The certificates are for the services that workflows talk to.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /barid /usr/local/bin/barid
RUN useradd --uid 10001 --no-create-home barid && install -d -o barid /data
USER barid
ENV PORT=4026 DATA=/data
VOLUME /data
EXPOSE 4026
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s \
  CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/$PORT && printf 'GET /api/health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q ' 200 ' <&3"]
CMD ["barid"]
