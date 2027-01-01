/**
 * The H7 version. vite.config.ts sets it from the workspace Cargo.toml;
 * an unbuilt page (the tests) says "dev".
 */
export const CLIENT_VERSION: string = process.env.H7_BUILD_VERSION ?? "dev"
