# Calix, as one of the desktop apps in ~/projects: the targets the desktop
# app contract (~/dotfiles/docs/app-contract.md) asks every app for. The
# scripts/*.sh beside it are upstream's release tooling and keep upstream's
# app ID; this fork installs through `make install`.

.PHONY: help run dev leaks test test-live lint fmt build install uninstall package clean

PREFIX  ?= $(HOME)/.local
DATADIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)

# The app ID the binary runs as (APP_ID in src/lib.rs, which a test holds
# this to). dist/ keeps upstream's files under upstream's ID, so they are
# renamed on the way in and upstream's edits to them still merge.
APP_ID      := dev.jaeho.Calix
UPSTREAM_ID := com.smallswope.Calix

# Tests run with scratch XDG folders and a session bus that isn't there, so no
# test can reach the real calendar, settings, keyring, notifications or portal.
TEST_HOME := $(CURDIR)/target/test-home
TEST_ENV  := env XDG_CONFIG_HOME=$(TEST_HOME)/config XDG_DATA_HOME=$(TEST_HOME)/data \
	XDG_STATE_HOME=$(TEST_HOME)/state XDG_CACHE_HOME=$(TEST_HOME)/cache \
	DBUS_SESSION_BUS_ADDRESS=unix:path=$(TEST_HOME)/no-bus

help:            ## this list
	@grep -E '^[a-z-]+:.*##' $(MAKEFILE_LIST) | sed 's/:.*## /\t/' | expand -t18

run:             ## the window in a headless sway of its own, with a private bus and scratch XDG folders (scripts/dev)
	scripts/dev window

dev: run         ## the same as run

leaks:           ## the widget-leak test (src/gui_leaks.rs), in the dev sway rather than on the real display
	scripts/dev leaks

test: test-live  ## unit tests, cut off from the real desktop and data
	rm -rf $(TEST_HOME)
	mkdir -p $(TEST_HOME)
	$(TEST_ENV) cargo test --all-targets

test-live:       ## the installed launcher never runs a failed build
	scripts/test-calix-live

lint:            ## the CI gates other than the tests
	cargo check --no-default-features
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

fmt:             ## cargo fmt
	cargo fmt

build:           ## the release binary the launcher runs -> target/release/calix
	cargo build --release

install: build   ## the live launcher, desktop entry, icon and metainfo in ~/.local (no sudo)
	install -d $(PREFIX)/bin $(DATADIR)/applications $(DATADIR)/metainfo
	sed 's|^DEFAULT_ROOT="@ROOT@"|DEFAULT_ROOT="$(CURDIR)"|' scripts/calix-live > $(PREFIX)/bin/calix
	chmod 755 $(PREFIX)/bin/calix
	sed -e 's|$(UPSTREAM_ID)|$(APP_ID)|g' -e 's|^Exec=calix$$|Exec=$(PREFIX)/bin/calix|' \
		dist/$(UPSTREAM_ID).desktop > $(DATADIR)/applications/$(APP_ID).desktop
	install -Dm644 dist/$(UPSTREAM_ID).svg $(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg
	sed 's|$(UPSTREAM_ID)\.desktop|$(APP_ID).desktop|; s|<id>$(UPSTREAM_ID)</id>|<id>$(APP_ID)</id>|' \
		dist/$(UPSTREAM_ID).metainfo.xml > $(DATADIR)/metainfo/$(APP_ID).metainfo.xml

uninstall:       ## remove the launcher, desktop entry, icon and metainfo (calendars, settings and keyring entries stay)
	rm -f $(PREFIX)/bin/calix $(DATADIR)/applications/$(APP_ID).desktop \
	      $(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg $(DATADIR)/metainfo/$(APP_ID).metainfo.xml

package:         ## build the Arch package from packaging/PKGBUILD
	cd packaging && makepkg -f

clean:           ## cargo clean
	cargo clean
