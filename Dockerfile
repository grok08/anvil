# syntax=docker/dockerfile:1.7
FROM docker:27-cli AS docker-cli

FROM oven/bun:1.4.2 AS build
WORKDIR /app
COPY . .
RUN bun install --frozen-lockfile
RUN bun run build:web

FROM oven/bun:1.4.2 AS runtime
WORKDIR /app
# The server drives the sandbox daemon through the Docker CLI over TLS.
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=build --chown=bun:bun /app /app
RUN mkdir -p /data && chown bun:bun /data

ENV NODE_ENV=production \
    ANVIL_HOST=0.0.0.0 \
    ANVIL_PORT=3001 \
    ANVIL_DB_PATH=/data/anvil.db \
    ANVIL_WEB_DIST=/app/apps/web/dist

USER bun
EXPOSE 3001
VOLUME ["/data"]
HEALTHCHECK --interval=10s --timeout=5s --start-period=20s --retries=6 \
  CMD bun -e "const r = await fetch('http://127.0.0.1:3001/api/health'); process.exit(r.ok ? 0 : 1)"
CMD ["bun", "run", "apps/server/src/index.ts"]
