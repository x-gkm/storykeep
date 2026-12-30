// Shows how much of the program has arrived while it is loading (see `index.html`).
export default function () {
  return {
    onStart: () => {},
    // The size sent ahead is that of the compressed file: only what arrived is known.
    onProgress: ({ current }) => window.storykeep.arrived(current),
    onComplete: () => {},
    onSuccess: () => {},
    onFailure: () => window.storykeep.trouble("load"),
  };
}
