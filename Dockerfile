FROM rust:1.97-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS deps
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && touch src/lib.rs \
    && cargo build --release --locked

FROM deps AS notices
COPY scripts/third-party-notices.sh ./scripts/
COPY notices ./notices
RUN sh scripts/third-party-notices.sh /notices

FROM deps AS build
COPY src ./src
RUN touch src/main.rs src/lib.rs \
    && cargo build --release --locked

FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
ARG VCS_REF=unknown
ARG VERSION=unknown
LABEL org.opencontainers.image.title="theatron-relay" \
      org.opencontainers.image.description="Public address relay for Theatron Online Sharing" \
      org.opencontainers.image.source="https://github.com/theatronmc/relay" \
      org.opencontainers.image.revision="${VCS_REF}" \
      org.opencontainers.image.version="${VERSION}"
COPY --from=notices /notices /usr/share/doc/theatron-relay
COPY NOTICE LICENSE-APACHE LICENSE-MIT /usr/share/doc/theatron-relay/
COPY --from=build /src/target/release/theatron-relay /usr/local/bin/theatron-relay
EXPOSE 25565 443 9100
ENTRYPOINT ["/usr/local/bin/theatron-relay"]
CMD ["/etc/theatron-relay/relay.toml"]
