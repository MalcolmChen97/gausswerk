// Web Workers for the threaded web build (see lib.rs). This file is both the
// page's helper (`spawn_worker`) and each worker's script: a worker loads the
// wasm-bindgen glue, instantiates the page's module on its shared memory and
// runs one piece of work.

export function hardware_concurrency() {
  return navigator.hardwareConcurrency || 4;
}

// The jobs' workers running (`job`: a worker for lib.rs's `spawn`; others are
// the background pool's), each as the function that ends it.
const jobs = new Set();

export function spawn_worker(glue, module, memory, work, done, job) {
  let finished = false;
  const worker = new Worker(import.meta.url, { type: "module", name: "Gausswerk worker" });
  const end = (ok) => {
    // A worker that fails to load may fire `error` after `message`.
    if (!finished) {
      finished = true;
      jobs.delete(end);
      worker.terminate();
      done(ok);
      // A pool worker that failed leaves the jobs waiting on it hanging.
      if (!ok && !job) {
        for (const endJob of [...jobs]) {
          endJob(false);
        }
      }
    }
  };
  if (job) {
    jobs.add(end);
  }
  worker.onmessage = (event) => end(event.data === true);
  worker.onerror = (event) => {
    console.error("Gausswerk worker failed:", event.message);
    end(false);
  };
  worker.postMessage([glue, module, memory, work]);
}

if (typeof WorkerGlobalScope !== "undefined" && self instanceof WorkerGlobalScope) {
  self.onmessage = async (event) => {
    const [glue, module, memory, work] = event.data;
    let ok = false;
    try {
      const bindings = await import(glue);
      // wasm-bindgen runs `main` on the first thread only.
      const wasm = await bindings.default({ module_or_path: module, memory });
      ok = bindings.gw_threads_run(work);
      // Frees this thread's stack and thread-locals. Skipped after a trap:
      // the worker may have died holding the allocator's lock.
      wasm.__wbindgen_thread_destroy();
    } catch (e) {
      console.error("Gausswerk worker:", e);
    }
    self.postMessage(ok);
  };
}
