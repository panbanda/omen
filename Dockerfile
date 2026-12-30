FROM debian:13-slim
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 65532 --create-home nonroot \
    && git config --system --add safe.directory '*'
COPY omen /usr/local/bin/omen
USER nonroot
ENTRYPOINT ["/usr/local/bin/omen"]
