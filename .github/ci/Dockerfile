# CI image: every check runs inside this BuildKit build, so the runner needs only Docker. The
# aarch64 stages (arm64, parity-arm64, fuzz on arm64) build natively on ubuntu-24.04-arm.
# The crate depends on two dobbo-ca ports (deflate-rs, jpeg-rs) by git rev. They are fetched once
# in the `deps` stage; every later step runs offline.
# Every tool is installed in a stage before `COPY . .`, so a new commit does not install it again,
# and the fetch runs from the manifests and lockfiles alone, so a commit that leaves them alone
# does not fetch again.
# parity.yml passes this tag with its digest, which is part of the key of the Go oracle cache.
ARG GO_IMAGE=golang:1.27-bookworm

FROM rust:1.100.1-bookworm AS toolchain
# Docker Hub has no rust:1.101 image yet, so rustup installs the compiler.
RUN rustup toolchain install 1.101.0 --profile minimal -c rustfmt,clippy && rustup default 1.101.0
RUN rustup component add rustfmt clippy && rustup target add aarch64-unknown-linux-gnu
WORKDIR /src

# Only the manifests, with an empty target for what they name, so cargo can resolve them: the
# crate's, and the fuzz crate's (tests/fuzz, its own lockfile, a stub for every [[bin]] path).
FROM toolchain AS deps
COPY Cargo.toml Cargo.lock ./
COPY tests/fuzz/Cargo.toml tests/fuzz/Cargo.lock tests/fuzz/
RUN mkdir -p src tests/fuzz/fuzz_targets && touch src/lib.rs \
    && grep -o 'fuzz_targets/[a-z_0-9]*\.rs' tests/fuzz/Cargo.toml | sed 's|^|tests/fuzz/|' | xargs touch
RUN CARGO_NET_GIT_FETCH_WITH_CLI=true cargo fetch --locked && CARGO_NET_GIT_FETCH_WITH_CLI=true cargo fetch --locked --manifest-path tests/fuzz/Cargo.toml \
    && rm -rf src tests

FROM toolchain AS src
COPY --from=deps /usr/local/cargo/registry /usr/local/cargo/registry
COPY --from=deps /usr/local/cargo/git /usr/local/cargo/git
ENV CARGO_NET_OFFLINE=true
COPY . .

# The checks run in the build, so a red check fails the build; a rerun of the same source is a
# BuildKit cache hit. The target dir is a cache mount, so it persists across builds. No SIMD here,
# so there is no scalar-tier run and no NEON module to lint. `cargo test` includes the doc-tests.
FROM src AS ci
# The target cache is shared by every branch and cargo compares mtimes: another branch's newer
# build would be reused as this one's, so every cargo step touches the sources first.
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    cargo fmt --check
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && cargo clippy --locked --all-targets -- -D warnings
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && cargo test --locked
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && cargo build --locked --target aarch64-unknown-linux-gnu

# aarch64 tests, native on ubuntu-24.04-arm. The crate has no SIMD of its own; what is
# aarch64-specific is the NEON code of deflate-rs (adler32) and jpeg-rs, reached through the
# filter and image tests, run for both tiers of those crates (the second run sets
# DEFLATE_SIMD=scalar JPEG_SIMD=scalar, which deflate-rs and jpeg-rs read; pdf-rs itself has no
# SIMD tier, and Go's image/jpeg has none).
FROM src AS arm64
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && cargo test --locked
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && DEFLATE_SIMD=scalar JPEG_SIMD=scalar cargo test --locked --lib

# Go parity: the Go oracle (tests/parity/go, vendored, no token) writes the inputs and runs every
# operation; the Rust example runs the same inputs; the two output trees must be equal. The Go side
# is vendored under tests/parity/go: pdf-go at 113d693 (upstream) and the public modules it builds
# with (deps), all through `replace` directives, so the build needs no network and no token.
# build.sh applies tests/parity/go/patches/determinism.patch (sorted map loops, a clock hook and a
# random hook) to a copy of upstream, which stays verbatim in the repository.
FROM ${GO_IMAGE} AS go-oracle
ENV GOTOOLCHAIN=local CGO_ENABLED=0 GOFLAGS=-mod=mod GOPROXY=off
WORKDIR /src
COPY tests/parity/go tests/parity/go
RUN --mount=type=cache,id=pdf-go-build,target=/root/.cache/go-build sh tests/parity/go/build.sh /out/oracle

FROM go-oracle AS go-gen
ENV GOMEMLIMIT=3GiB
COPY tests/data tests/data
RUN /out/oracle -gen tests/data /inputs && ls /inputs | wc -l && du -sh /inputs

# Stage parity only: the Go side of shard SHARD of SHARDS. The shards are a round robin over the
# sorted input names, and the sidecars follow their input. /shard holds `in` (this shard's inputs),
# `out` (the Go tree) and `all` (the names of every input, for the completeness check).
# The run-twice check (docs/design.md section 10): Go seeds every map's iteration order per
# process, so a second run walks the maps in other orders. Any difference is a map loop that the
# determinism patch misses. The two runs are two processes side by side.
# parity.yml restores a saved /shard as the build context `go-cache`, which replaces the empty stage
# below. The inputs are saved with the Go tree: the encrypted variants have random salts. A saved
# tree must name the same inputs as this commit's -gen, else the stage fails.
FROM scratch AS go-cache

FROM go-gen AS go-run
ARG SHARD=0
ARG SHARDS=1
RUN --mount=type=bind,from=go-cache,target=/cache \
    ls /inputs | grep -Ev '\.(limits|fill)$' | LC_ALL=C sort > /tmp/all \
    && if [ -f /cache/all ]; then diff /tmp/all /cache/all && cp -r /cache /shard; else \
      mkdir -p /shard/in && cp /tmp/all /shard/all \
      && awk -v n="$SHARDS" -v k="$SHARD" 'NR % n == k' /shard/all | while IFS= read -r f; do cp "/inputs/$f" /shard/in/; for s in limits fill; do if [ -f "/inputs/$f.$s" ]; then cp "/inputs/$f.$s" /shard/in/; fi; done; done \
      && { /out/oracle /shard/in /shard/out & a=$!; /out/oracle /shard/in /shard/out-2 & b=$!; wait $a && wait $b; } \
      && diff -rq /shard/out /shard/out-2 && rm -rf /shard/out-2; \
    fi \
    && du -sh /shard && ls /shard/out | wc -l

# What ci-cache.yml saves.
FROM scratch AS go-export
COPY --from=go-run /shard /

# Stage parity-arm64 only. The subset the aarch64 oracle runs: every 16th input and its `.limits`
# and `.fill` sidecars. Go runs it again, so the two trees have the same names.
FROM go-gen AS go-sub
RUN mkdir /sub && ls /inputs | grep -Ev '\.(limits|fill)$' | awk 'NR % 16 == 0' | while IFS= read -r f; do cp "/inputs/$f" /sub/; for s in limits fill; do if [ -f "/inputs/$f.$s" ]; then cp "/inputs/$f.$s" /sub/; fi; done; done \
    && /out/oracle /sub /go-sub && ls /sub | wc -l && ls /go-sub | wc -l

# The Go trees are bind mounts from go-run and go-sub, not COPY, so a commit does not copy
# them again after `COPY . .`. The Rust oracle is built once and runs twice side by side, with
# `-threads 1` and with the default max_threads, and both outputs must equal the Go tree. Both Rust
# outputs are deleted after the diffs, pass or fail (each diff status is kept, then rm, then exit),
# so the layer and the cache export stay small.
# One file per (input, config): at least 3 configs per input, so the floor is 2 x inputs.
# /report names every input, and the inputs that this shard compared (from the output file names).
FROM src AS parity
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    --mount=type=bind,from=go-run,source=/shard,target=/shard,rw \
    echo "$(ls /shard/in | wc -l) inputs, $(ls /shard/out | wc -l) outputs" \
    && [ "$(ls /shard/out | wc -l)" -ge "$(( $(ls /shard/in | wc -l) * 2 ))" ] \
    && find src examples tests -name "*.rs" -exec touch {} + && cargo build --locked --release --example oracle \
    && { O=target/release/examples/oracle; $O -threads 1 /shard/in /rust-out-1 & a=$!; $O /shard/in /rust-out & b=$!; wait $a && wait $b; } \
    && { sh tests/parity/diff.sh /shard/out /rust-out-1; s=$?; sh tests/parity/diff.sh /shard/out /rust-out; t=$?; rm -rf /rust-out-1 /rust-out; [ $s -eq 0 ] && [ $t -eq 0 ]; } \
    && mkdir /report && cp /shard/all /report/all \
    && ls /shard/out | sed 's/\.[a-z]\.txt$//' | grep -vxE '_build|_font' | LC_ALL=C sort -u > /report/checked

FROM scratch AS parity-report
COPY --from=parity /report /

# aarch64 against Go, native on ubuntu-24.04-arm: the oracle example on the subset, once per tier
# of the crates (the NEON code of deflate-rs and jpeg-rs, then DEFLATE_SIMD=scalar
# JPEG_SIMD=scalar, read by those crates, not by pdf-rs; Go has no SIMD); the output must equal
# Go's. Settles the amd64/arm64 shift mask question of docs/design.md.
# The oracle example is its own stage, so BuildKit builds it while go-sub runs. The two tiers then
# run side by side; each diff status is kept, so both are reported.
FROM src AS arm64-oracle
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && cargo build --locked --release --example oracle \
    && cp target/release/examples/oracle /usr/local/bin/oracle-rs

FROM arm64-oracle AS parity-arm64
RUN --mount=type=bind,from=go-sub,source=/sub,target=/sub,rw \
    --mount=type=bind,from=go-sub,source=/go-sub,target=/go-sub,rw \
    echo "$(ls /sub | wc -l) inputs, $(ls /go-sub | wc -l) outputs" \
    && [ "$(ls /go-sub | wc -l)" -ge "$(( $(ls /sub | wc -l) * 2 ))" ] \
    && { oracle-rs -threads 1 /sub /arm-out & a=$!; DEFLATE_SIMD=scalar JPEG_SIMD=scalar oracle-rs /sub /arm-out-scalar & b=$!; wait $a && wait $b; } \
    && { sh tests/parity/diff.sh /go-sub /arm-out; s=$?; sh tests/parity/diff.sh /go-sub /arm-out-scalar; t=$?; rm -rf /arm-out /arm-out-scalar; [ $s -eq 0 ] && [ $t -eq 0 ]; }


# The seeds of the document targets: the small test PDFs (under 300 KB) and a sample of the
# oracle's `-gen` outputs (the mutations and the synthesized inputs), flat in /seeds/pdf. The
# inputs are stage go-gen, the one the parity stages use, so the inputs are the same files.
FROM toolchain AS fuzz-seeds
COPY tests/data tests/data
RUN mkdir -p /seeds/pdf \
    && find tests/data -name '*.pdf' -size -300k | sort | while IFS= read -r f; do cp "$f" "/seeds/pdf/$(echo "$f" | tr '/ ' '__')"; done
RUN --mount=type=bind,from=go-gen,source=/inputs,target=/inputs,rw \
    find /inputs -name '*.pdf' -size -64k | sort | awk 'NR % 25 == 0' | head -400 | while IFS= read -r f; do cp "$f" "/seeds/pdf/gen_$(basename "$f")"; done \
    && ls /seeds/pdf | wc -l && du -sh /seeds/pdf

# Fuzzing (fuzz.yml): nightly and cargo-fuzz, with the targets built into the image. The
# workflow runs it with `docker run`, so a BuildKit cache hit cannot skip the fuzzing. The same
# stage builds natively on x86_64 and on aarch64.
FROM toolchain AS fuzz-tools
RUN rustup toolchain install nightly --profile minimal \
    && cargo install cargo-fuzz --locked --version 0.13.1

FROM fuzz-tools AS fuzz
COPY --from=deps /usr/local/cargo/registry /usr/local/cargo/registry
COPY --from=deps /usr/local/cargo/git /usr/local/cargo/git
ENV CARGO_NET_OFFLINE=true
COPY . .
COPY --from=fuzz-seeds /seeds/pdf tests/fuzz/seeds/pdf
RUN mkdir -p tests/fuzz/corpus tests/fuzz/artifacts \
    && cp tests/data/filter/*.txt tests/fuzz/seeds/parse_content/ \
    && cargo +nightly fuzz build --fuzz-dir tests/fuzz


# Benchmark (bench.yml): the Go oracle, the Rust bench example and the generated inputs in one
# image, so the two sides run on the same machine. `oracle -genbench` writes the inputs by class
# (docs/benchmarks.md).
FROM go-oracle AS go-bench
ENV GOMEMLIMIT=3GiB
COPY tests/data tests/data
RUN /out/oracle -genbench tests/data /bench-in && du -sh /bench-in

FROM src AS bench
COPY --from=go-oracle /out/oracle /usr/local/bin/oracle
COPY --from=go-bench /bench-in /bench-in
RUN --mount=type=cache,id=pdf-target,target=/src/target \
    find src examples tests -name "*.rs" -exec touch {} + && cargo build --locked --release --example bench && cp target/release/examples/bench /usr/local/bin/bench
