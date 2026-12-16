.PHONY: build test demo run simulate panel install clean doctor

build:
	cargo build --release

test:
	cargo test

demo: build
	@bash scripts/demo.sh

run: build
	./target/release/desknamer run

simulate: build
	./target/release/desknamer simulate

panel: build
	./target/release/desknamer panel

doctor: build
	./target/release/desknamer doctor --backend simulate

install: build
	@mkdir -p $(HOME)/.local/bin
	cp target/release/desknamer $(HOME)/.local/bin/desknamer
	@echo "installed → $(HOME)/.local/bin/desknamer"

clean:
	cargo clean
