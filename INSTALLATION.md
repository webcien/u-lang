# Installation Guide

Complete instructions for installing and setting up U on your system.

---

## System Requirements

### Minimum Requirements

- **OS**: Linux, macOS, or Windows (with WSL)
- **RAM**: 2 GB
- **Disk**: 500 MB free space
- **Internet**: For downloading dependencies

### Required Software

| Software | Version | Purpose |
|----------|---------|---------|
| **Rust** | 1.92.0+ | Compile the compiler and workspace tools |
| **C99 Compiler** | GCC / Clang / `zig cc` | Compile generated C code |
| **Zig** *(optional)* | 0.13.0+ | Cross-compilation and `wasm32-freestanding` targets |
| **Git** | 2.30+ | Clone repository |

---

## Installation Steps

### Step 1: Install Rust

If you don't have Rust installed:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Verify installation:

```bash
rustc --version  # Should be 1.92.0+
cargo --version  # Should be 1.92.0+
```

### Step 2: Install a C99 Compiler (and Optional Zig)

Any C99-compatible compiler (`gcc`, `clang`, or `zig cc`) works for compiling U programs on your host platform. Install **Zig** only if you need cross-compilation or `wasm32-freestanding` builds.

Download Zig from [ziglang.org](https://ziglang.org/download/):

**Linux:**
```bash
# Download (replace VERSION with latest)
wget https://ziglang.org/download/0.13.0/zig-linux-x86_64-0.13.0.tar.xz

# Extract
tar xf zig-linux-x86_64-0.13.0.tar.xz
sudo mv zig-0.13.0 /opt/zig

# Add to PATH
export PATH="/opt/zig:$PATH"
```

**macOS:**
```bash
# Using Homebrew
brew install zig

# Or download manually from ziglang.org
```

**Windows:**
```bash
# Download from https://ziglang.org/download/
# Extract to C:\zig
# Add C:\zig to PATH
```

Verify installation:

```bash
zig version  # Should be 0.13.0+
```

### Step 3: Clone the Repository

```bash
git clone https://github.com/webcien/u-lang.git
cd u-lang
```

### Step 4: Build the Workspace

From the repository root:

```bash
cargo build --workspace --release
```

This builds the following binaries in `target/release/`:
- `ul` — U compiler CLI
- `u-lsp` — Language Server Protocol server
- `u-dap` — Debug Adapter Protocol server
- `u-registry` — Package registry server

Verify build:

```bash
./target/release/ul --version  # u 1.0.0-rc.1
```

### Step 5: Add to PATH (Optional)

**Linux/macOS:**
```bash
# Temporary (current session only)
export PATH="$PATH:$(pwd)/target/release"

# Permanent (add to ~/.bashrc or ~/.zshrc)
echo 'export PATH="$PATH:'"$(pwd)/target/release"'"' >> ~/.bashrc
source ~/.bashrc
```

**Windows (PowerShell):**
```powershell
$env:PATH += ";$(pwd)\target\release"
```

---

## Verification

Test the installation:

```bash
# Create a test file
cat > hello.ul << 'EOF'
fn main() {
    print("Hello from U!");
}
EOF

# Compile
./target/release/ul build hello.ul

# Run
./hello
```

Expected output:
```
Hello from U!
```

---

## Troubleshooting

### "command not found: rustc"

**Solution**: Rust is not installed or not in PATH.

```bash
# Install Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Activate Rust
source $HOME/.cargo/env
```

### "command not found: zig"

**Solution**: Zig is only required for cross-compilation and `wasm32-freestanding` targets. For native host builds, install `gcc` or `clang` instead, or add Zig to your `PATH`:

```bash
# Download and extract Zig
# Add to PATH
export PATH="/path/to/zig:$PATH"
```

### "error: linker `zig` not found"

**Solution**: If you are cross-compiling or targeting `wasm32-freestanding`, ensure Zig is installed and in your `PATH` (for native builds, any C99 compiler such as `gcc`, `clang`, or `zig cc` can be used):

```bash
# Find zig
which zig

# Add to PATH
export PATH="/path/to/zig:$PATH"
```

### "error: could not compile `u`"

**Solution**: Check Rust version and dependencies.

```bash
# Update Rust
rustup update

# Clean and rebuild
cargo clean
cargo build --workspace --release
```

### "error: failed to run custom build command"

**Solution**: Missing system dependencies.

**Linux (Ubuntu/Debian):**
```bash
sudo apt-get update
sudo apt-get install -y build-essential
```

**Linux (Fedora/RHEL):**
```bash
sudo dnf groupinstall -y "Development Tools"
```

**macOS:**
```bash
xcode-select --install
```

---

## Updating U

To update to the latest version:

```bash
cd u-lang
git pull origin master
cargo build --workspace --release
```

---

## Uninstalling U

To remove U:

```bash
# Remove repository
rm -rf ~/u-lang

# Remove from PATH (if added)
# Edit ~/.bashrc or ~/.zshrc and remove the PATH line
```

---

## Development Setup

If you want to contribute to U:

1. **Fork** the repository on GitHub
2. **Clone** your fork:
   ```bash
   git clone https://github.com/YOUR_USERNAME/u-lang.git
   cd u-lang
   ```
3. **Create** a feature branch:
   ```bash
   git checkout -b feature/your-feature
   ```
4. **Build** and test:
   ```bash
   cargo build --workspace --release
   cargo test --workspace --release
   ```
5. **Format** and lint:
   ```bash
   cargo fmt
   cargo clippy --release
   ```

See [CONTRIBUTING.md](CONTRIBUTING.md) for more details.

---

## Next Steps

After installation:

1. **Read** [README.md](README.md) for overview
2. **Check** [SPEC.md](docs/SPEC.md) for language syntax
3. **Try** examples in `examples/` directory
4. **Build** your first program
5. **Join** the community on GitHub

---

## Getting Help

- **Documentation**: [docs/SPEC.md](docs/SPEC.md)
- **FAQ**: [FAQ.md](FAQ.md)
- **Issues**: [GitHub Issues](https://github.com/webcien/u-lang/issues)
- **Discussions**: [GitHub Discussions](https://github.com/webcien/u-lang/discussions)

---

**U: Making systems programming safe, simple, and fun.**

*Installation Guide (v1.0.0-rc.1) — December 21, 2026*
