/** Subscribe, and drop the listener if the caller already cancelled. */
export function bindAsyncUnlisten(listen: () => Promise<() => void>): () => void {
  let stop = () => {};
  let stopped = false;
  void listen().then((unlisten) => {
    if (stopped) {
      unlisten();
      return;
    }
    stop = unlisten;
  });
  return () => {
    stopped = true;
    stop();
  };
}
