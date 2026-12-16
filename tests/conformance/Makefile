SHELL := /bin/bash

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
	./lib/tests/mutate.sh
