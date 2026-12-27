// The H7 version this window was built as.

/**
 * The H7 version. scripts/build.ts sets it from the workspace Cargo.toml;
 * an unbuilt TUI (bun src/main.tsx, the tests) says "dev".
 */
export const CLIENT_VERSION: string = process.env.H7_BUILD_VERSION ?? "dev"
