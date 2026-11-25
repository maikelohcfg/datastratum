FROM rust:1.96.1-bookworm@sha256:a339861ae23e9abb272cea45dfafde21760d2ce6577a70f8a926153677902663

ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get -qq update && apt-get -qq install -y --no-install-recommends \
    libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev \
    librsvg2-dev xvfb xauth dbus-x11 ca-certificates wget xz-utils \
    && rm -rf /var/lib/apt/lists/*

ARG NODE_VERSION=24.21.0
ARG PNPM_VERSION=9.15.0
RUN set -eu; \
    case "$(dpkg --print-architecture)" in amd64) arch=x64 ;; arm64) arch=arm64 ;; *) exit 1 ;; esac; \
    archive="node-v${NODE_VERSION}-linux-${arch}.tar.xz"; \
    cd /tmp; \
    wget -q "https://nodejs.org/dist/v${NODE_VERSION}/${archive}"; \
    wget -q "https://nodejs.org/dist/v${NODE_VERSION}/SHASUMS256.txt"; \
    awk -v name="$archive" '$2 == name' SHASUMS256.txt | sha256sum --check --strict -; \
    tar -xJf "$archive" --strip-components=1 -C /usr/local; \
    rm "$archive" SHASUMS256.txt; \
    npm install --global "pnpm@${PNPM_VERSION}" --no-audit --no-fund; \
    useradd --user-group --create-home smoketest

RUN apt-get -qq update && apt-get -qq install -y --no-install-recommends \
    python3-gi python3-pyatspi at-spi2-core gnome-keyring \
    && rm -rf /var/lib/apt/lists/*

COPY build-and-smoke.sh /opt/datastratum/build-and-smoke.sh
WORKDIR /work
CMD ["/bin/bash", "/opt/datastratum/build-and-smoke.sh"]
