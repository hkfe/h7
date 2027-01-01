# syntax=docker/dockerfile:1
#
# ghcr.io/hkfe/h7-server: the H7 server in a container, with Claude Code.
# Built by .github/workflows/docker.yml from a release's Linux archives
# (nothing is compiled here), for linux/amd64 and linux/arm64. The build
# context is a folder holding:
#
#   amd64/          the unpacked h7-<version>-x86_64-unknown-linux-gnu archive
#   arm64/          the unpacked h7-<version>-aarch64-unknown-linux-gnu archive
#   entrypoint.sh   packaging/docker/entrypoint.sh
#
# Run it, and open the terminal client inside it:
#
#   export CLAUDE_CODE_OAUTH_TOKEN=...   # from `claude setup-token`
#   docker run -d --name h7 -p 127.0.0.1:7457:7457 \
#     -e CLAUDE_CODE_OAUTH_TOKEN \
#     -v h7-home:/data/h7 -v h7-claude:/home/h7/.claude -v "$PWD":/work \
#     ghcr.io/hkfe/h7-server
#   docker exec -it h7 h7
#
# Claude Code signs in from CLAUDE_CODE_OAUTH_TOKEN (`claude setup-token`)
# or ANTHROPIC_API_KEY; neither is ever baked into the image. The server
# listens on its local socket (/data/h7/run/h7.sock) and on WebSocket port
# 7457 on every address inside the container (`--public`), so a published
# port reaches it. Only paired client keys link (`h7-server pair`); the
# WebSocket is plain, so publish it on the host's 127.0.0.1 or put TLS in
# front. See docs/reference/docker.md.

# glibc 2.41: newer than any release build needs.
FROM debian:trixie-slim

ARG TARGETARCH
# Claude Code's own installer takes stable, latest or a version.
ARG CLAUDE_VERSION=stable

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git python3 tini \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --create-home --uid 1000 --shell /bin/bash h7 \
    && mkdir -p /data/h7 /home/h7/.claude /work \
    && chown h7:h7 /data/h7 /home/h7/.claude /work

COPY ${TARGETARCH}/ /opt/h7/
COPY entrypoint.sh /usr/local/bin/h7-entrypoint
RUN chmod 0755 /opt/h7/h7 /opt/h7/h7-server /usr/local/bin/h7-entrypoint \
    && ln -s /opt/h7/h7 /usr/local/bin/h7 \
    && ln -s /opt/h7/h7-server /usr/local/bin/h7-server \
    && printf 'docker\n' > /opt/h7/packaged-by \
    && h7-server --version

USER h7
# `none` leaves it out: docker.yml's pull request builds, which only check
# that the image builds.
# Downloaded first, not piped: a failed download must fail the build.
RUN if [ "${CLAUDE_VERSION}" != none ]; then \
        curl -fsSL -o /tmp/claude-install.sh https://claude.ai/install.sh \
        && bash /tmp/claude-install.sh "${CLAUDE_VERSION}" \
        && rm /tmp/claude-install.sh \
        && test -x /home/h7/.local/bin/claude; \
    fi

ENV PATH=/home/h7/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    H7_HOME=/data/h7 \
    CLAUDE_CONFIG_DIR=/home/h7/.claude

VOLUME ["/data/h7", "/home/h7/.claude", "/work"]
WORKDIR /work
EXPOSE 7457

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s CMD test -S /data/h7/run/h7.sock || exit 1

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/h7-entrypoint"]
# The home's socket, for `docker exec ... h7`, and the WebSocket on every
# address of the container, for clients outside it. Arguments after the
# image name replace these.
CMD ["serve", "--listen", "pipe:/data/h7/run/h7.sock", "--listen", "ws:0.0.0.0:7457", "--public"]
