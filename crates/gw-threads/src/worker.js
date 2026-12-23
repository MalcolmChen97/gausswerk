// Web Workers for the threaded web build (see lib.rs). This file is both the
// page's helper (`spawn_worker`) and each worker's script: a worker loads the
// wasm-bindgen glue, instantiates the page's module on its shared memory and
// runs pieces of work. A worker apart instantiates it on a memory of its own
// instead, and calls a function the module exports.

export function hardware_concurrency() {
  return navigator.hardwareConcurrency || 4;
}

// The jobs' workers running (`job`: a worker for lib.rs's `spawn`; others are
// the background pool's), each as the function that ends it.
const jobs = new Set();

// Job workers that finished their work and wait for more: starting a worker
// and instantiating the module takes some milliseconds.
const idle = [];

// `kind`: "job" (lib.rs's `spawn`), "pool" (the background pool's), "own"
// (`spawn_own`: work that may wait for the browser) or "apart"
// (`spawn_apart`: `work` is the name of an export and its arguments, and the
// function returned ends it). `here` runs what a worker hands the page
// (`on_page`), a pointer to it.
export function spawn_worker(glue, module, memory, work, done, kind, here) {
  const job = kind === "job";
  let finished = false;
  const worker =
    (job && idle.pop()) || new Worker(import.meta.url, { type: "module", name: "Gausswerk worker" });
  const end = (ok) => {
    // A worker that fails to load may fire `error` after `message`.
    if (!finished) {
      finished = true;
      jobs.delete(end);
      worker.onmessage = worker.onerror = null;
      if (!ok || kind === "apart") {
        // It may have trapped half way: never run anything on it again. (A
        // worker apart holds nothing of the page's memory, so it can just
        // go: the browser frees its own memory with it.)
        worker.terminate();
      } else if (job && idle.length < hardware_concurrency()) {
        idle.push(worker);
      } else {
        // Frees its stack and thread-locals, then closes.
        worker.postMessage("close");
      }
      done(ok);
      // A pool worker that failed leaves the jobs waiting on it hanging.
      if (!ok && kind === "pool") {
        for (const endJob of [...jobs]) {
          endJob(false);
        }
      }
    }
  };
  if (job) {
    jobs.add(end);
  }
  worker.onmessage = (event) => {
    if (typeof event.data === "number") {
      here(event.data);
    } else {
      end(event.data === true);
    }
  };
  worker.onerror = (event) => {
    console.error("Gausswerk worker failed:", event.message);
    end(false);
  };
  worker.postMessage([glue, module, memory, work, kind]);
  return () => {
    if (!finished) {
      console.warn("Gausswerk worker ended");
      end(false);
    }
  };
}

if (typeof WorkerGlobalScope !== "undefined" && self instanceof WorkerGlobalScope) {
  // The glue and the module's instance on this thread, made for the first
  // piece of work.
  let ready;
  self.onmessage = async (event) => {
    if (event.data === "close") {
      const [, wasm] = await ready;
      wasm.__wbindgen_thread_destroy();
      self.close();
      return;
    }
    const [glue, module, memory, work, kind] = event.data;
    const apart = kind === "apart";
    let ok = false;
    try {
      // wasm-bindgen runs `main` on the first thread of a memory only: on
      // the page's, the page; apart (no memory given, so the glue makes
      // one), this worker.
      ready ??= import(glue).then(async (bindings) => [
        bindings,
        await bindings.default(apart ? { module_or_path: module } : { module_or_path: module, memory }),
      ]);
      const [bindings] = await ready;
      if (apart) {
        const [entry, args] = work;
        ok = await bindings[entry](...args);
      } else if (kind === "own") {
        ok = await bindings.gw_threads_run_own(work);
      } else {
        ok = bindings.gw_threads_run(work);
      }
    } catch (e) {
      console.error("Gausswerk worker:", e);
    }
    self.postMessage(ok);
  };
}
