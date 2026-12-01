CARGO_FLAGS = --release
BIN = target/release
IMAGE = bigosdb

.PHONY: all test pit docker clean

# Buduje serwer: target/release/bigosdb
all:
	cargo build $(CARGO_FLAGS)

# Testy modułów (w src/) i testy w tests/
test:
	cargo test $(CARGO_FLAGS)

# Testy przez publiczny interfejs REST (etap 8)
pit: all
	@echo "Testy PIT pojawią się w etapie 8"

# Obraz Dockera z bazą danych (Dockerfile w etapie 7)
docker:
	docker build -t $(IMAGE) .

clean:
	cargo clean
