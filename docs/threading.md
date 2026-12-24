# Threading

`Limits::max_threads` is the most OS threads one call uses, the calling thread included. 1 spawns
no thread; 0 counts as 1. Every call is serial today, so `max_threads` is honoured because no
thread is spawned. The crate has no thread pool and no threading dependency. The default is
`std::thread::available_parallelism()`, read once. The memory budget (`max_alloc`) covers all
threads together, and the cancel flag stops all of them. The output is byte-identical for every
value of `max_threads`: the parity job runs the Rust oracle with `-threads 1` and with the default,
and both outputs must equal Go's.

## Phase 1: serial

No in-scope pdf-go code starts a goroutine, and Go's budgets are order-dependent (the cumulative
decode budget is charged in the order Go touches streams). So the whole crate runs on the calling
thread today, and `max_threads` is accepted and documented but no thread is spawned. Parse,
validate, optimize, the writer, `extract_image` (it changes the shared decode budget) and PNG
deflate (bit-exact with Go) are serial on purpose.

## Phase 2: object-stream prefetch (WP 29)

Only if the benchmark ([benchmarks.md](benchmarks.md)) is above 1.10 times Go on the object-stream
or validate classes: workers decode object streams speculatively with the per-stream limit, and the
calling thread commits each result at the point where Go first touches that stream, applying the
entry count, the capacity budget and `max_parsed_bytes` there. A worker that cannot charge the
ledger drops its prefetch and that stream decodes serially, so speculation never creates an error.
