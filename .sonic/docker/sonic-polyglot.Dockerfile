# Rust image plus the language toolchains used by the polyglot CI lanes.
# The base has no default on purpose: it comes only from the build-arg of
# the one command that builds it (`.sonic/ci.yml`'s build-sonic-polyglot),
# so the polyglot image always compiles on the sonic-rust that build just
# produced — a build that does not pass it fails loudly instead of
# resolving a stale same-tag image from the local store.
ARG RUST_IMAGE
FROM ${RUST_IMAGE}

ENV DEBIAN_FRONTEND=noninteractive \
    PATH=/usr/local/go/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    PIP_BREAK_SYSTEM_PACKAGES=1 \
    UV_BREAK_SYSTEM_PACKAGES=1

# python3.12 is the interpreter. cargo test -p relate-python links
# libpython (PyO3 without extension-module), which needs the unversioned
# libpython3.12.so from python3.12-dev.
RUN apt-get update && apt-get install -y --no-install-recommends \
        openjdk-21-jdk-headless \
        openssl \
        python-is-python3 \
        python3-pip \
        python3.12 \
        python3.12-dev \
    && rm -rf /var/lib/apt/lists/*

ARG NODE_VERSION=22.20.0
ARG GO_VERSION=1.22.12
# Maven comes from the Apache archive, not apt: the distro package is 3.8.x
# and surefire/failsafe 3.7 need Maven 3.9.0. The tarball is pinned by
# SHA-512 (the digest Apache publishes beside it).
ARG MAVEN_VERSION=3.9.16
ARG MAVEN_SHA512=831a8591fe20c8243b1dbe7d71e3244f31d1665b0804b2e825e38cbbe5ce0cafb8338851f90780735568773e0a6cd07bbec107cda0b896b008b861075358b6f6

# --no-same-owner: the Node archive is owned by "iojs", and root-run tar
# would hand that owner to /usr/local/bin, lib, include and share. Stages
# run with all capabilities dropped, so root then cannot write /usr/local/bin
# (uv pip install --system fails with "Permission denied").
RUN arch="$(uname -m)" \
    && case "$arch" in \
        x86_64) node_arch=x64; go_arch=amd64 ;; \
        aarch64|arm64) node_arch=arm64; go_arch=arm64 ;; \
        *) echo "unsupported architecture: $arch" >&2; exit 1 ;; \
    esac \
    && curl -fsSL "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${node_arch}.tar.xz" \
        | tar --no-same-owner -xJ -C /usr/local --strip-components=1 \
    && curl -fsSL "https://go.dev/dl/go${GO_VERSION}.linux-${go_arch}.tar.gz" \
        | tar --no-same-owner -xz -C /usr/local \
    && curl -LsSf https://astral.sh/uv/install.sh | env UV_INSTALL_DIR=/usr/local/bin sh \
    && curl -fsSLo /tmp/maven.tgz "https://archive.apache.org/dist/maven/maven-3/${MAVEN_VERSION}/binaries/apache-maven-${MAVEN_VERSION}-bin.tar.gz" \
    && echo "${MAVEN_SHA512}  /tmp/maven.tgz" | sha512sum -c - \
    && mkdir -p /opt/maven \
    && tar --no-same-owner -xz -C /opt/maven --strip-components=1 -f /tmp/maven.tgz \
    && rm /tmp/maven.tgz \
    && ln -s /opt/maven/bin/mvn /usr/local/bin/mvn \
    && rustup target add wasm32-unknown-unknown \
    && node --version \
    && go version \
    && uv --version \
    && java -version \
    && mvn -version

WORKDIR /workspace
