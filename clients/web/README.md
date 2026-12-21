# H7 web client

H7 in a browser tab: `h7 web` serves this app on 127.0.0.1 and passes its
messages to your h7-server. The contract (gateway, WebSocket, layout,
which lane owns which folder) is [docs/design/web-client.md](../../docs/design/web-client.md).

```sh
npm ci
npm run dev          # the app behind the mock gateway; open the link it prints
npm run typecheck
npm test
npm run build        # static files in dist/app/
```

`bun run <script>` works the same (CI uses it). Tests use the mock
gateway (`mock/gateway.ts`), never a real server or `claude`.
