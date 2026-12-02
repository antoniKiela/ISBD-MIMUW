CARGO_FLAGS = --release
BIN = target/release
IMAGE = bigosdb

.PHONY: all test pit docker clean

# Buduje serwer: target/release/bigosdb
all:
	cargo build $(CARGO_FLAGS)

# Testy modułów (w src/)
test:
	cargo test $(CARGO_FLAGS)

# Testy przez publiczny interfejs REST
pit: all
	@echo "Brak testów PIT"

# Obraz Dockera z bazą danych
docker:
	docker build -t $(IMAGE) .

clean:
	cargo clean
