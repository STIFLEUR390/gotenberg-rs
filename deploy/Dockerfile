# Static musl build, then an empty runtime image.
#
# The binary has no bundled runtime dependency: no Go, no Chromium, no LibreOffice. Embedded:
# `lopdf` PDF stages and `office2pdf` for DOCX/XLSX/PPTX. Optional external engines are not
# in the image: a static Obscura binary can be mounted and pointed to with RENDERER_BIN
# (without it `/forms/chromium/*` answers 404), and `--libreoffice-bin` enables `soffice`
# for ODF/legacy formats. The image needs a CA bundle (outbound `downloadFrom` over TLS)
# and a writable `/tmp` (one temp directory per request, removed on drop).

# syntax=docker/dockerfile:1
FROM rust:1.100-bookworm AS build

# aws-lc-sys (via rustls) and ring compile C: they need a C toolchain pointed at musl.
RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-unknown-linux-musl

WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY tests ./tests
RUN cargo build --release --target x86_64-unknown-linux-musl \
    && install -d -m 1777 /empty-tmp

FROM scratch
COPY --from=build /src/target/x86_64-unknown-linux-musl/release/gotenberg-rs /gotenberg-rs
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /empty-tmp /tmp

# Nobody, as in distroless: the process writes only under its own temp directories.
USER 65532:65532
EXPOSE 3000
ENTRYPOINT ["/gotenberg-rs"]
