# Compatibility shim — recipes delegate to Justfile. Prefer: just <recipe>
COVERAGE_MIN ?= 80
export COVERAGE_MIN

.PHONY: all fmt fmt-check lint test conformance schemas build coverage coverage-html coverage-open check

all: check

fmt:
	just fmt

fmt-check:
	just fmt-check

lint:
	just lint

test:
	just test

conformance:
	just conformance

schemas:
	just schemas

build:
	just build

coverage:
	just coverage

coverage-html:
	just coverage-html

coverage-open:
	just coverage-open

check:
	just check
