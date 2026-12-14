.DEFAULT_GOAL := help

CARGO ?= cargo
NODE ?= node
CARGO_TARGET_DIR ?= target
DEV_DB ?= $(CARGO_TARGET_DIR)/chron-dev.sqlite3
DEV_PORT ?= 54877
RPM_OUT ?= target/rpm-dist
AUDIT_FLAGS ?=

.PHONY: help build run fmt fmt-check lint test check test-browser test-keyring audit security rpm

help:
	@printf '%s\n' \
	  'make build         Build the debug binary' \
	  'make run           Start the development server (DEV_DB, DEV_PORT)' \
	  'make fmt           Format Rust code' \
	  'make fmt-check     Check Rust formatting' \
	  'make lint          Run Clippy with warnings denied' \
	  'make test          Run the Rust tests' \
	  'make check         Check formatting, lint, tests, and Git whitespace' \
	  'make test-browser  Run Playwright with a temporary database' \
	  'make test-keyring  Test concurrent recovery in an isolated GNOME Keyring' \
	  'make audit         Check dependencies (AUDIT_FLAGS)' \
	  'make security      Check dependencies, indexed files, workflows and key recovery' \
	  'make rpm           Build Fedora RPMs (RPM_OUT)'

build:
	$(CARGO) build --locked --target-dir "$(CARGO_TARGET_DIR)"

run:
	$(CARGO) run --locked --target-dir "$(CARGO_TARGET_DIR)" -- --database "$(DEV_DB)" serve --port "$(DEV_PORT)"

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

lint:
	$(CARGO) clippy --locked --target-dir "$(CARGO_TARGET_DIR)" --all-targets -- -D warnings

test:
	$(CARGO) test --locked --target-dir "$(CARGO_TARGET_DIR)"

check: fmt-check lint test
	git diff --check
	git diff --cached --check

test-browser: build
	@set -eu; \
	tmp=$$(mktemp -d); \
	"$(CARGO_TARGET_DIR)/debug/chron" --database "$$tmp/chron.sqlite3" serve --port 0 >"$$tmp/server.log" 2>&1 & \
	pid=$$!; \
	trap 'kill "$$pid" 2>/dev/null || :; wait "$$pid" 2>/dev/null || :; rm -rf -- "$$tmp"' EXIT; \
	trap 'exit 130' INT; \
	trap 'exit 143' TERM; \
	url=; \
	for attempt in $$(seq 1 100); do \
	    url=$$(sed -n 's/^Chron is listening at //p' "$$tmp/server.log"); \
	    [ -z "$$url" ] || break; \
	    kill -0 "$$pid" 2>/dev/null || break; \
	    sleep 0.1; \
	done; \
	if [ -z "$$url" ]; then \
	    printf '%s\n' 'The Chron test server did not start.' >&2; \
	    cat "$$tmp/server.log" >&2; \
	    exit 1; \
	fi; \
	$(NODE) tests/browser.mjs --url "$$url"

audit:
	packaging/check-release.sh $(AUDIT_FLAGS)

test-keyring:
	tests/keyring.sh $(CARGO) test --locked --target-dir "$(CARGO_TARGET_DIR)" --bin chron

security: audit
	$(CARGO) deny --locked check licenses sources
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf -- "$$tmp"' EXIT; \
	git checkout-index --all --prefix="$$tmp/"; \
	gitleaks dir --redact=100 --no-banner "$$tmp"
	actionlint
	zizmor --offline --persona auditor --min-confidence high .github
	$(MAKE) test-keyring

rpm:
	packaging/build-rpm.sh "$(RPM_OUT)"
