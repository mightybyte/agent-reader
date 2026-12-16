# Release automation for agent-reader.
#
# The release itself is cut by GitHub Actions: pushing the tag v<VERSION> makes
# .github/workflows/release.yml build all six targets into a draft, verify every
# asset landed, and promote it. This Makefile is the local half of that. It
# refuses to tag unless the tree is in the state the workflow assumes — main,
# clean, level with origin, changelog written, CI green on that exact commit —
# then pushes the tag and watches the run to the end.
#
#   make release-check   is HEAD ready to tag? (no side effects)
#   make release         check, tag, push the tag, watch the Release workflow
#   make publish-first   one-time manual `cargo publish` for a brand-new crate
#   make publish         dispatch publish.yml for <VERSION> on crates.io
#
# The version comes from Cargo.toml and the tag is v<that version>. release.yml
# verifies the two agree, so neither is a parameter here.

SHELL := /bin/sh
.DEFAULT_GOAL := help

CRATE   := $(shell sed -n 's/^name = "\(.*\)"$$/\1/p' Cargo.toml | head -n1)
VERSION := $(shell sed -n 's/^version = "\(.*\)"$$/\1/p' Cargo.toml | head -n1)
TAG     := v$(VERSION)

ifeq ($(VERSION),)
$(error could not read the package version from Cargo.toml)
endif

# `cargo` normally lives in ~/.cargo/bin, which is not on PATH in the non-login
# shell make gives a recipe, so resolve it here rather than failing on find.
CARGO := $(shell command -v cargo 2>/dev/null || ls "$$HOME/.cargo/bin/cargo" 2>/dev/null || echo cargo)

.PHONY: help release-check release publish-first publish

help:
	@echo "make release-check   verify HEAD is ready to release (no side effects)"
	@echo "make release         tag $(TAG), push it, watch the Release workflow"
	@echo "make publish-first   manual first publish to crates.io (new crate only)"
	@echo "make publish         dispatch publish.yml for $(VERSION) on crates.io"

# Everything release.yml assumes, checked before a tag exists that could not be
# taken back. The CI gate is the real test suite (build, tests, doc tests, the
# install-from-tarball check and the 90% coverage gate), so nothing is re-run
# locally here — this only reads what CI already decided for this commit.
release-check:
	@set -eu; \
	fail() { echo "release-check: $$*" >&2; exit 1; }; \
	branch=$$(git symbolic-ref --short -q HEAD || echo detached); \
	[ "$$branch" = main ] || fail "on '$$branch'; releases are cut from main"; \
	[ -z "$$(git status --porcelain)" ] || fail "the working tree is dirty: commit or stash first"; \
	git fetch --quiet origin main || fail "could not fetch origin: are you online?"; \
	[ "$$(git rev-parse HEAD)" = "$$(git rev-parse refs/remotes/origin/main)" ] \
	  || fail "main is not level with origin/main: pull or push first"; \
	grep -q "^version = \"$(VERSION)\"$$" Cargo.toml || fail "Cargo.toml is not at $(VERSION)"; \
	grep -A1 "^name = \"$(CRATE)\"$$" Cargo.lock | grep -q "^version = \"$(VERSION)\"$$" \
	  || fail "Cargo.lock is not at $(VERSION): run cargo build and commit the lockfile"; \
	grep -q "^## \[$(VERSION)\]" CHANGELOG.md \
	  || fail "CHANGELOG.md has no '## [$(VERSION)]' section"; \
	if awk '/^## \[Unreleased\]/ { u=1; next } /^## / { u=0 } /^\[[^]]*\]:/ { u=0 } NF && u { found=1 } END { exit found ? 0 : 1 }' CHANGELOG.md; then \
	  fail "CHANGELOG.md still has entries under [Unreleased]: move them into [$(VERSION)]"; \
	fi; \
	if git rev-parse -q --verify "refs/tags/$(TAG)" >/dev/null; then fail "tag $(TAG) already exists locally"; fi; \
	if git ls-remote --exit-code --tags origin "refs/tags/$(TAG)" >/dev/null 2>&1; then fail "tag $(TAG) already exists on origin"; fi; \
	sha=$$(git rev-parse HEAD); \
	id=""; \
	for _ in 1 2 3 4 5 6 7 8 9 10; do \
	  id=$$(gh run list -w ci.yml --event push --commit "$$sha" --limit 1 \
	          --json databaseId --jq '.[0].databaseId // empty'); \
	  if [ -n "$$id" ]; then break; fi; \
	  sleep 2; \
	done; \
	[ -n "$$id" ] || fail "no CI run found for $$sha: push the commit to main first"; \
	state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	case "$$state" in \
	  "completed success") ;; \
	  completed*) fail "CI run $$id ended with: $${state#completed } — $$(gh run view "$$id" --json url --jq .url)"; ;; \
	  *) echo "waiting for CI run $$id ($${state% *})..."; \
	     gh run watch "$$id" --compact || true; \
	     n=0; \
	     state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	     while [ "$${state%% *}" != completed ] && [ $$n -lt 240 ]; do \
	       [ $$n -eq 0 ] && echo "  still running: $$(gh run view "$$id" --json url --jq .url)"; \
	       n=$$((n + 1)); sleep 5; \
	       state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	     done; \
	     [ "$$state" = "completed success" ] \
	       || fail "CI run $$id: $$state — $$(gh run view "$$id" --json url --jq .url)"; ;; \
	esac; \
	echo "$(TAG) is ready: main at $$(git rev-parse --short HEAD), CI green"

# Pushing the tag is what starts release.yml. The run promotes its own draft only
# after every target built and every expected asset is attached, so a complete
# run here means all six platforms plus SHA256SUMS are public.
release: release-check
	@set -eu; \
	git tag -a "$(TAG)" -m "Release $(TAG)"; \
	git push origin "$(TAG)"; \
	echo "pushed $(TAG); waiting for the Release workflow to start..."; \
	id=""; \
	for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do \
	  id=$$(gh run list -w release.yml --event push --limit 20 \
	          --json databaseId,headBranch \
	          --jq '.[] | select(.headBranch == "'"$(TAG)"'") | .databaseId' | head -n1); \
	  if [ -n "$$id" ]; then break; fi; \
	  sleep 2; \
	done; \
	[ -n "$$id" ] || { echo "the Release workflow did not start for $(TAG)" >&2; exit 1; }; \
	echo "watching release run $$id: $$(gh run view "$$id" --json url --jq .url)"; \
	gh run watch "$$id" --compact || true; \
	n=0; \
	state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	while [ "$${state%% *}" != completed ] && [ $$n -lt 240 ]; do \
	  n=$$((n + 1)); sleep 5; \
	  state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	done; \
	if [ "$$state" != "completed success" ]; then \
	  echo >&2; \
	  echo "Release run $$id: $$state — $$(gh run view "$$id" --json url --jq .url)" >&2; \
	  echo "Re-run the failed jobs only — the tag and the draft already exist, so a" >&2; \
	  echo "whole-workflow re-run would fail at 'gh release create':" >&2; \
	  echo "    gh run rerun $$id --failed" >&2; \
	  exit 1; \
	fi; \
	gh release view "$(TAG)" --json url,isDraft,assets \
	  --jq '"released \(.url)\n  draft:  \(.isDraft)\n  assets: \(.assets | length)"'

# crates.io last, and separately: it is the one step that cannot be undone.
# publish.yml refuses to run without a published release carrying SHA256SUMS,
# re-installs the binary from its own package tarball, then publishes with a
# short-lived trusted-publishing token (no stored registry secret). The run sits
# on the 'crates-io' environment, so it may wait for your approval.
#
# The one thing it cannot do is create the crate: trusted publishing is
# configured on an existing crate, so the *first* version goes up by hand —
# publish-first below — and this target takes over from the second release on.
publish:
	@set -eu; \
	fail() { echo "publish: $$*" >&2; exit 1; }; \
	if ! rel=$$(gh release view "$(TAG)" --json url,isDraft,assets \
	             --jq '"\(.isDraft) \(.assets | map(.name) | contains(["SHA256SUMS"]))"'); then \
	  fail "no GitHub release $(TAG): run 'make release' first"; \
	fi; \
	[ "$$rel" = "false true" ] \
	  || fail "release $(TAG) is not a published release with SHA256SUMS (isDraft/SHA256SUMS: $$rel): run 'make release' first"; \
	already=$$(curl -fs -A agent-reader-makefile "https://crates.io/api/v1/crates/$(CRATE)/$(VERSION)" >/dev/null 2>&1 && echo yes || echo no); \
	[ "$$already" = no ] || fail "$(CRATE) $(VERSION) is already published; crates.io never lets a version be re-published"; \
	exists=$$(curl -fs -A agent-reader-makefile "https://crates.io/api/v1/crates/$(CRATE)" >/dev/null 2>&1 && echo yes || echo no); \
	[ "$$exists" = yes ] || fail "$(CRATE) is not on crates.io yet and trusted publishing cannot create a crate: \
run 'make publish-first' for the first version, then add the trusted publisher for publish.yml in the crate's crates.io settings"; \
	before=$$(gh run list -w publish.yml --event workflow_dispatch --limit 1 \
	           --json databaseId --jq '.[0].databaseId // empty'); \
	gh workflow run publish.yml -f confirm="$(VERSION)"; \
	id=""; \
	for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do \
	  id=$$(gh run list -w publish.yml --event workflow_dispatch --limit 1 \
	          --json databaseId --jq '.[0].databaseId // empty'); \
	  if [ -n "$$id" ] && [ "$$id" != "$$before" ]; then break; fi; \
	  sleep 2; \
	done; \
	[ -n "$$id" ] && [ "$$id" != "$$before" ] || fail "the publish workflow did not start"; \
	echo "watching publish run $$id: $$(gh run view "$$id" --json url --jq .url)"; \
	echo "  (if it waits on the crates-io environment, approve it there)"; \
	n=0; \
	state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	while [ "$${state%% *}" != completed ] && [ $$n -lt 360 ]; do \
	  n=$$((n + 1)); sleep 5; \
	  state=$$(gh run view "$$id" --json status,conclusion --jq '"\(.status) \(.conclusion)"'); \
	done; \
	[ "$$state" = "completed success" ] \
	  || fail "publish run $$id: $$state — $$(gh run view "$$id" --json url --jq .url)"; \
	echo "$(CRATE) $(VERSION) is published: https://crates.io/crates/$(CRATE)"

# The first publish, by hand: crates.io cannot issue a trusted-publishing token
# for a crate that does not exist yet. Needs `cargo login <api token>` to have
# been run once. Same preconditions as publish.yml — the release must already
# be public with its checksums, and the tree must be exactly the tagged commit.
publish-first:
	@set -eu; \
	fail() { echo "publish-first: $$*" >&2; exit 1; }; \
	if ! rel=$$(gh release view "$(TAG)" --json url,isDraft,assets \
	             --jq '"\(.isDraft) \(.assets | map(.name) | contains(["SHA256SUMS"]))"'); then \
	  fail "no GitHub release $(TAG): run 'make release' first"; \
	fi; \
	[ "$$rel" = "false true" ] \
	  || fail "release $(TAG) is not a published release with SHA256SUMS: run 'make release' first"; \
	[ "$$(git rev-parse HEAD)" = "$$(git rev-parse "$(TAG)^{commit}")" ] \
	  || fail "HEAD is not the commit tagged $(TAG)"; \
	[ -z "$$(git status --porcelain)" ] || fail "the working tree is dirty"; \
	exists=$$(curl -fs -A agent-reader-makefile "https://crates.io/api/v1/crates/$(CRATE)" >/dev/null 2>&1 && echo yes || echo no); \
	[ "$$exists" = no ] || fail "$(CRATE) already exists on crates.io: use 'make publish' instead"; \
	"$(CARGO)" package --locked; \
	"$(CARGO)" publish --locked; \
	echo "$(CRATE) $(VERSION) is published: https://crates.io/crates/$(CRATE)"; \
	echo "next: add a trusted publisher for publish.yml (owner mightybyte, repo agent-reader,"; \
	echo "workflow publish.yml, environment crates-io) in the crate's crates.io settings"
