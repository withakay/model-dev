.PHONY: build test lint install

CARGO ?= cargo
BINARY ?= models-dev
PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin

build:
	$(CARGO) build --release

test:
	$(CARGO) test

lint:
	$(CARGO) clippy --all-targets --all-features -- -D warnings

install:
	mkdir -p "$(BINDIR)"
	$(CARGO) install --path . --force --root "$(PREFIX)"
