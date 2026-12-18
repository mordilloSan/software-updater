# Software Updater: the everyday commands. "make" alone lists them.
# Run all of them as yourself, not with sudo ("make install" asks for the password itself).

.DEFAULT_GOAL := help
.PHONY: help dev build install

# make dev DEMO=1        play mode: made-up updates, nothing changes
# make dev PAGE=history  open on that page (see "Testing aids" in README.md)
PAGE ?= updates
DEMO ?=

help: ## List these commands
	@echo "Software Updater"
	@awk -F ':.*## ' '/^[a-z-]+:.*## / { printf "  make %-9s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@echo "Options for make dev:  DEMO=1 (made-up updates, nothing changes)  PAGE=history (start on that page)"

# (SOFTWARE_PAGE makes it a test copy: it stands apart from the installed window if that is open.)
dev: ## Build a debug copy and open its window, apart from the installed one
	SOFTWARE_PAGE=$(PAGE) $(if $(DEMO),SOFTWARE_DEMO=1) cargo run --locked -p software-updater

build: ## Build for release into .build/dist/: the window, its top-bar icon, the icon's checks, the root helper
	@[ "$$(id -u)" != 0 ] || { echo "Run make build as yourself, not with sudo." >&2; exit 1; }
	sh tools/build.sh

install: build ## Build, then install for every user of this computer (asks for your password)
	sudo sh tools/install.sh
