# Contributing to CodeRunner

Thank you for your interest in contributing to CodeRunner! We welcome contributions from the community.

## Table of Contents

- [Code of Conduct](#code-of-conduct)
- [Getting Started](#getting-started)
- [Development Setup](#development-setup)
- [How to Contribute](#how-to-contribute)
- [Pull Request Process](#pull-request-process)
- [Coding Standards](#coding-standards)
- [Testing](#testing)
- [Commit Message Guidelines](#commit-message-guidelines)
- [Questions?](#questions)

## Code of Conduct

This project adheres to a Code of Conduct that all contributors are expected to follow. Please read [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) before contributing.

## Getting Started

1. **Fork the repository** on GitHub
2. **Clone your fork** locally:
   ```bash
   git clone https://github.com/YOUR_USERNAME/CodeRunner.git
   cd CodeRunner
   ```
3. **Add upstream remote**:
   ```bash
   git remote add upstream https://github.com/Hemanthkumar2k04/CodeRunner.git
   ```
4. **Create a branch** for your changes:
   ```bash
   git checkout -b feature/your-feature-name
   ```

## Development Setup

### Prerequisites

- Docker 28 or newer
- [Rust](https://rustup.rs/)
- Node.js 20.19+ or 22.12+ (`.nvmrc` pins 24)

### Setup Instructions

1. **Run the setup script:**

   ```bash
   ./setup.sh
   ```

   This builds the Docker images, the client and the server. It is for Linux and macOS; on Windows, use WSL.

2. **Start the development servers:**

   ```bash
   # Terminal 1 - Server
   cd server-rust && cargo run

   # Terminal 2 - Client
   cd client && npm run dev
   ```

3. **Access the application:**
   - Client, updated as you edit: http://localhost:5173
   - Server, with the client as it was last built: http://localhost:3000

## How to Contribute

### Reporting Bugs

Before submitting a bug report:

- Check if the issue has already been reported
- Verify the bug exists in the latest version
- Collect information about your environment

When submitting a bug report, include:

- Clear and descriptive title
- Steps to reproduce the issue
- Expected vs actual behavior
- Screenshots or error messages
- Environment details (OS, Node version, Docker version)

### Suggesting Features

Feature suggestions are welcome! Please:

- Use a clear and descriptive title
- Provide detailed description of the proposed feature
- Explain why this feature would be useful
- Consider implementation details if possible

### Contributing Code

We welcome code contributions! Here are areas where you can help:

- **Bug fixes**: Check open issues labeled `bug`
- **Features**: Look for issues labeled `enhancement` or `good first issue`
- **Documentation**: Improve README, docs, or code comments
- **Tests**: Add or improve test coverage
- **Performance**: Optimize existing code
- **Infrastructure**: Improve Docker configurations, build scripts

## Pull Request Process

1. **Update your fork** with the latest upstream changes:

   ```bash
   git fetch upstream
   git rebase upstream/master
   ```

2. **Make your changes** in your feature branch:
   - Write clean, readable code
   - Follow the coding standards
   - Add tests for new functionality
   - Update documentation as needed

3. **Test your changes**:

   ```bash
   ./scripts/run-tests.sh
   cd client && npm run lint
   ```

4. **Commit your changes** following the [commit message guidelines](#commit-message-guidelines):

   ```bash
   git add .
   git commit -m "feat: add new feature"
   ```

5. **Push to your fork**:

   ```bash
   git push origin feature/your-feature-name
   ```

6. **Open a Pull Request**:
   - Use a clear and descriptive title
   - Fill out the PR template completely
   - Link related issues
   - Confirm the checks above pass locally (there is no CI)
   - Request review from maintainers

### PR Review Process

- Maintainers will review your PR within a few days
- Address any requested changes promptly
- Keep the PR focused on a single feature/fix
- Be patient and respectful during the review process

## Coding Standards

### Rust

- `cargo fmt` and `cargo clippy --all-targets -- -D warnings` must pass
- Errors that a user can cause get a message that says what to do

### TypeScript/JavaScript

- Use TypeScript for type safety
- Follow existing code style (ESLint in `client/`)
- Use meaningful variable and function names
- Add comments for complex logic
- Keep functions small and focused

### Code Style

```typescript
// ✅ Good
const executeCode = async (
  code: string,
  language: string,
): Promise<ExecutionResult> => {
  // Implementation
};

// ❌ Bad
const exec = async (c: string, l: string) => {
  // Implementation
};
```

### File Organization

- Place components in `client/src/components/`
- Place client utilities in `client/src/lib/` and server modules in `server-rust/src/`
- Add client tests next to the files they test with `.test.ts` or `.test.tsx` extension. Unit tests of the server are in the same file as the code; tests with real programs are in `server-rust/tests/`
- Update documentation when adding new features

## Testing

All contributions should include appropriate tests:

### Client Tests

```bash
cd client
npm run test:run      # Run tests once
npm test              # Watch mode
npm run test:coverage # Coverage report
```

### Server Tests

```bash
cd server-rust
cargo test                                      # Unit tests
cargo build && node --test "tests/*.test.mjs"   # Real programs in Docker
```

### Everything

```bash
./scripts/run-tests.sh
```

See the [testing guide](docs/testing.md) for running single tests.

### Writing Tests

- Write unit tests for all new functions
- Import the code under test. The existing client tests exercise copies of the logic, so don't use them as a template
- Add tests for new endpoints
- Ensure test coverage remains high
- Test edge cases and error scenarios

## Commit Message Guidelines

We follow conventional commits for clear commit history:

### Format

```
<type>(<scope>): <subject>

<body>

<footer>
```

### Types

- `feat`: New feature
- `fix`: Bug fix
- `docs`: Documentation changes
- `test`: Adding or updating tests
- `refactor`: Code refactoring
- `perf`: Performance improvements
- `chore`: Build process or tooling changes
- `style`: Code style changes (formatting, missing semicolons, etc.)

### Examples

```
feat(client): add keyboard shortcuts modal

Added a modal that displays all available keyboard shortcuts.
Users can access it by pressing Ctrl+K or clicking the help icon.

Closes #123
```

```
fix(server): remove containers of users who left during a run

They stayed until the server was restarted.

Fixes #456
```

## Questions?

If you have questions about contributing:

- Open an issue with the `question` label
- Check existing issues for similar questions
- Review the documentation in the `docs/` directory

## Recognition

Contributors will be recognized in:

- GitHub's contributor list
- Project documentation (if making significant contributions)

Thank you for contributing to CodeRunner! 🚀
