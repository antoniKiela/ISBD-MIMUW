FROM rust:1.99 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:stable-slim
COPY --from=build /src/target/release/bigosdb /usr/local/bin/bigosdb

VOLUME /var/lib/bigos
RUN mkdir -p /data

EXPOSE 8080
CMD ["bigosdb", "8080", "/var/lib/bigos"]
