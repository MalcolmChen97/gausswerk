// Holds back the page's frames while the GPU is behind (frames_in_flight.rs
// says why).

// Until `behind()` is false, a frame asked for waits for the screen's next one,
// and the next. `ran()` is called after each that wasn't held back.
export function hold_frames(behind, ran) {
  const request = window.requestAnimationFrame.bind(window);
  const cancel = window.cancelAnimationFrame.bind(window);
  // The browser's id for a frame held back, by the id its caller has: each
  // wait is a request of its own, and the caller may cancel the frame.
  const held = new Map();

  window.requestAnimationFrame = (callback) => {
    const frame = (time) => {
      if (behind()) {
        held.set(id, request(frame));
        return;
      }
      held.delete(id);
      callback(time);
      ran();
    };
    const id = request(frame);
    return id;
  };
  window.cancelAnimationFrame = (id) => {
    cancel(held.get(id) ?? id);
    held.delete(id);
  };
}
