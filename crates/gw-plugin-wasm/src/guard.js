// Keeps track of whose code a plugin's worker runs, the app's or the
// plugin's, in a word the page can see (guard.rs says why).

const IN_APP = 0;
const IN_PLUGIN = 1;
const ENDED = 2;

// `at`: where the word is in `memory`, the app's. Call it once, on the
// worker, before the plugin's engine is made: the engine looks these
// functions of the browser's up as it uses them.
export function guard(memory, at) {
  const state = new Int32Array(memory.buffer, at, 1);
  const { Instance, Module, instantiate } = WebAssembly;
  const { apply } = Reflect;

  // WebAssembly functions of instances made here. Any other function is
  // taken for the app's, which errs on the safe side: the page never ends a
  // worker in code it takes for the app's.
  const theirs = new WeakSet();
  // The app's functions, as instances made here import them.
  const wrapped = new WeakMap();

  // From the plugin's code, or from the app's (a function of the app's own
  // that no plugin is behind): returns which. Never, if the page has ended
  // the worker: it must touch nothing of the app's any more, until the
  // browser gets to stopping it.
  const enterApp = () => {
    const was = Atomics.compareExchange(state, 0, IN_PLUGIN, IN_APP);
    while (was === ENDED) {
      Atomics.wait(state, 0, ENDED);
    }
    return was;
  };

  const asPlugin = (call) => {
    Atomics.store(state, 0, IN_PLUGIN);
    try {
      return call();
    } finally {
      enterApp();
    }
  };

  const wrap = (ours) => {
    let wrapper = wrapped.get(ours);
    if (!wrapper) {
      wrapper = (...args) => {
        const was = enterApp();
        try {
          return ours(...args);
        } finally {
          if (was === IN_PLUGIN) {
            Atomics.store(state, 0, IN_PLUGIN);
          }
        }
      };
      wrapped.set(ours, wrapper);
    }
    return wrapper;
  };

  const wrapAll = (imports) => {
    const modules = {};
    for (const [module, names] of Object.entries(imports ?? {})) {
      modules[module] = {};
      for (const [name, value] of Object.entries(names)) {
        const ours = typeof value === "function" && !theirs.has(value);
        modules[module][name] = ours ? wrap(value) : value;
      }
    }
    return modules;
  };

  WebAssembly.Instance = new Proxy(Instance, {
    construct(target, [module, imports]) {
      const wrappedImports = wrapAll(imports);
      // Its start function is the plugin's code.
      const instance = asPlugin(() => new target(module, wrappedImports));
      for (const value of Object.values(instance.exports)) {
        if (typeof value === "function") {
          theirs.add(value);
        }
      }
      return instance;
    },
  });
  // At once, so that it's known when the start function runs. (Only the
  // page's thread may not make a big module's instance that way.)
  WebAssembly.instantiate = (source, imports) =>
    source instanceof Module
      ? new Promise((resolve) => resolve(new WebAssembly.Instance(source, imports)))
      : instantiate(source, imports);
  // How the engine calls a plugin's functions.
  Reflect.apply = (f, self, args) =>
    theirs.has(f) ? asPlugin(() => apply(f, self, args)) : apply(f, self, args);
}
