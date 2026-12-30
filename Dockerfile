# syntax=docker/dockerfile:1

FROM docker.io/library/rust:1-slim-trixie AS build
WORKDIR /src
COPY . .
# For testing the login against a fake provider.
ARG ASTRO_TEST_OPENID
RUN cargo build --release --locked

FROM docker.io/library/debian:trixie-slim AS fetch
# GE-Proton 11 is reported to hang with this game, so stay on the 10.x line.
ARG PROTON_VERSION=GE-Proton10-34
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl
RUN set -eu; \
    url="https://github.com/GloriousEggroll/proton-ge-custom/releases/download/${PROTON_VERSION}"; \
    cd /tmp; \
    curl -fsSLO "$url/${PROTON_VERSION}.sha512sum"; \
    curl -fsSLO "$url/${PROTON_VERSION}.tar.gz"; \
    sha512sum -c "${PROTON_VERSION}.sha512sum"; \
    mkdir -p /opt/proton /opt/steamcmd; \
    tar -xzf "${PROTON_VERSION}.tar.gz" -C /opt/proton --strip-components=1 --no-same-owner; \
    curl -fsSL https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz \
      | tar -xz -C /opt/steamcmd --no-same-owner; \
    chmod -R a+rX /opt/proton /opt/steamcmd; \
    chmod 755 /opt/steamcmd/steamcmd.sh /opt/steamcmd/linux32/steamcmd

FROM docker.io/library/debian:trixie-slim
LABEL org.opencontainers.image.title=astro-launcher-rs
# python3 runs Proton's own launch script; the 32-bit libgcc is for SteamCMD;
# the rest is what Wine loads even without a display.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates lib32gcc-s1 libdbus-1-3 libfontconfig1 libfreetype6 \
      libgnutls30 libstdc++6 libvulkan1 libx11-6 libxrandr2 python3 tzdata \
 && rm -rf /var/lib/apt/lists/* \
 && ln -sf /data/state/machine-id /etc/machine-id \
 && mkdir /data
COPY --from=fetch /opt /opt
COPY --from=build /src/target/release/astro-launcher-rs /usr/local/bin/
ENV LANG=C.UTF-8
VOLUME /data
EXPOSE 8777/udp 8080/tcp
HEALTHCHECK --interval=60s --timeout=10s --start-period=15m --retries=3 CMD ["astro-launcher-rs", "health"]
ENTRYPOINT ["astro-launcher-rs"]
