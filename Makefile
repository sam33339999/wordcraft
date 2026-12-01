# Developer shortcuts: fetch the optional build inputs, build and serve the web app.
# `make help` lists the targets. Every path and revision can be overridden on the command line,
# e.g. `make web CRAFT_FONTS_DIR=/abs/path/craft-fonts`.
#
# First time:   make setup      (wasm target, trunk, craft-fonts and craft-i18n checkouts)
# Web app:      make web        (release build into dist/web: the wasm, and fonts/ fetched when text needs them)
#               make web-serve  (serve dist/web on http://127.0.0.1:8771/?sample)

SHELL := bash
.SHELLFLAGS := -eu -o pipefail -c
.DEFAULT_GOAL := help

ROOT := $(abspath $(dir $(lastword $(MAKEFILE_LIST))))

# craft-fonts: the CJK, Arabic, Georgian... faces (build input CRAFT_FONTS_DIR, an absolute path).
# Pinned to the commit CI builds with.
CRAFT_FONTS_DIR ?= $(abspath $(ROOT)/../craft-fonts)
CRAFT_FONTS_REV ?= $(shell sed -n 's/.*craft-fonts-ref: *\([0-9a-f]*\).*/\1/p' $(ROOT)/.github/workflows/ci.yml | head -1)
CRAFT_FONTS_URL ?= https://github.com/storytold/craft-fonts.git

# craft-i18n: the interface translations and language data (build input CRAFT_I18N_DIR).
# Pinned by craft-i18n.rev.
CRAFT_I18N_DIR ?= $(abspath $(ROOT)/../craft-i18n)
CRAFT_I18N_REV ?= $(shell cat $(ROOT)/craft-i18n.rev)
CRAFT_I18N_URL ?= https://github.com/storytold/craft-i18n.git

WEB_PORT ?= 8771
WEB_DIST := $(ROOT)/dist/web

export CRAFT_FONTS_DIR
export CRAFT_I18N_DIR

.PHONY: help setup web-tools craft-fonts craft-i18n web web-dev web-serve web-package \
        web-check check run

help: ## List the targets
	@grep -E '^[a-zA-Z0-9_-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  \033[36m%-14s\033[0m %s\n", $$1, $$2}'
	@echo
	@echo "  CRAFT_FONTS_DIR=$(CRAFT_FONTS_DIR) @ $(CRAFT_FONTS_REV)"
	@echo "  CRAFT_I18N_DIR=$(CRAFT_I18N_DIR) @ $(CRAFT_I18N_REV)"

setup: web-tools craft-fonts craft-i18n ## Install the web tools and check out both build inputs

web-tools: ## Add the wasm32 target and install trunk (if missing)
	rustup target add wasm32-unknown-unknown
	@command -v trunk >/dev/null || cargo install trunk --locked

craft-fonts: ## Check out craft-fonts at CI's pinned commit
	@[ -d "$(CRAFT_FONTS_DIR)/.git" ] || git init -q "$(CRAFT_FONTS_DIR)"
	@git -C "$(CRAFT_FONTS_DIR)" remote get-url origin >/dev/null 2>&1 || git -C "$(CRAFT_FONTS_DIR)" remote add origin "$(CRAFT_FONTS_URL)"
	git -C "$(CRAFT_FONTS_DIR)" fetch -q --depth 1 origin $(CRAFT_FONTS_REV)
	git -C "$(CRAFT_FONTS_DIR)" checkout -q --detach FETCH_HEAD
	@echo "craft-fonts at $$(git -C "$(CRAFT_FONTS_DIR)" rev-parse --short HEAD)"

craft-i18n: ## Check out craft-i18n at the commit in craft-i18n.rev
	@[ -d "$(CRAFT_I18N_DIR)/.git" ] || git init -q "$(CRAFT_I18N_DIR)"
	@git -C "$(CRAFT_I18N_DIR)" remote get-url origin >/dev/null 2>&1 || git -C "$(CRAFT_I18N_DIR)" remote add origin "$(CRAFT_I18N_URL)"
	git -C "$(CRAFT_I18N_DIR)" fetch -q --depth 1 origin $(CRAFT_I18N_REV)
	git -C "$(CRAFT_I18N_DIR)" checkout -q --detach FETCH_HEAD
	@echo "craft-i18n at $$(git -C "$(CRAFT_I18N_DIR)" rev-parse --short HEAD)"

web: ## Release build of the web app into dist/web, with the CJK font in dist/web/fonts (needs `make setup` once)
	@[ -f "$(CRAFT_FONTS_DIR)/fonts/manifest.txt" ] || { echo "no craft-fonts at $(CRAFT_FONTS_DIR): run make craft-fonts" >&2; exit 1; }
	@[ -d "$(CRAFT_I18N_DIR)/locales" ] || { echo "no craft-i18n at $(CRAFT_I18N_DIR): run make craft-i18n" >&2; exit 1; }
	cd apps/wordcraft-web && trunk build --release
	@ls -lh $(WEB_DIST)/*.wasm

web-dev: ## Rebuild and serve the web app on every change (trunk serve, release mode)
	cd apps/wordcraft-web && trunk serve --release --port $(WEB_PORT)

web-serve: ## Serve the last build from dist/web
	@[ -f "$(WEB_DIST)/index.html" ] || { echo "no build in $(WEB_DIST): run make web" >&2; exit 1; }
	@echo "http://127.0.0.1:$(WEB_PORT)/?sample   (add &webgl to force the WebGL2 backend)"
	cd $(WEB_DIST) && python3 -m http.server $(WEB_PORT) --bind 127.0.0.1

web-package: ## Zip the web build for hosting (packaging/web/package.sh)
	packaging/web/package.sh

web-check: ## The repository's web checks: wasm32 check and layering
	cargo xtask wasm
	cargo xtask layers

check: ## The full CI gate for the workspace (cargo xtask ci)
	cargo xtask ci

run: ## Run the desktop app with the sample document and the control channel
	cargo run --release -p wordcraft -- --sample --control 7981
