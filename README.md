# Typica

Personal knowledge & media workspace: instant native startup, all-format native read/write, Cloudflare-native headless REST API + Streamable HTTP & `stdio` MCP, Rust shared core, and native Apple/Android/Linux/Windows clients.

- Architecture: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- Development workflow & gates: [AGENTS.md](AGENTS.md)

## Quick Start

### Backend (`backend/`)

```bash
cd backend
npm ci
cp .dev.vars.example .dev.vars
npx wrangler d1 migrations apply typica-db --local
npm run dev
```

### Rust CLI & `stdio` MCP (`core/`)

```bash
cargo build --manifest-path core/Cargo.toml --release -p typica-cli
./core/target/release/typica --help
./core/target/release/typica mcp --stdio
```

## Native Clients

### Apple (`apple/`, macOS / iOS)

```bash
sh apple/scripts/build-rust-ffi.sh
swift test --package-path apple
swift build --package-path apple -c release --product TypicaApp
```

### Android (`android/`)

```bash
sh android/scripts/build-rust-ffi.sh
gradle -p android :app:testDebugUnitTest :app:assembleDebug
```

Use `sh android/scripts/build-rust-ffi.sh --host-only` for host-only JVM unit tests without an Android NDK.

### Linux (`linux/`, GTK4 / Libadwaita)

```bash
cargo test --manifest-path linux/Cargo.toml --workspace
cargo build --manifest-path linux/Cargo.toml --release -p typica-linux-app
```

### Windows (`windows/`, WinUI 3 / .NET 8)

```powershell
./windows/scripts/build-rust-ffi.ps1 -Configuration Release
dotnet test windows/tests/Typica.Core.Tests/Typica.Core.Tests.csproj -c Release
dotnet build windows/Typica.sln -c Release -p:Platform=x64
```

## Gates & Cold-Start Benchmarks

```bash
node scripts/check-gates.mjs
node scripts/check-benchmarks.mjs
```
