SHELL := /bin/bash
MUTATE_BATCHES ?= 8

.PHONY: test golden mutate

test:
	./lib/tests/run-stack-drive-tests.sh
	./lib/tests/run-golden-tests.sh
	./lib/tests/run-harness-tests.sh
	./lib/tests/run-tests.sh

golden:
	@test -n "$(PROJECT)" || { echo "usage: make golden PROJECT=<project>" >&2; exit 2; }
	./run.sh --record-golden "$(PROJECT)"

mutate:
	@for i in $$(seq 1 $(MUTATE_BATCHES)); do \
	  ./lib/tests/mutate.sh --batch $$i/$(MUTATE_BATCHES) || exit $$?; \
	done
