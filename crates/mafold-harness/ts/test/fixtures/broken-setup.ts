import { harness } from "@mafold/harness";

// Each plugin would hook in, but its setup fails first.
export default harness({
  plugins: [
    {
      id: "offline",
      setup(api) {
        api.on("inbox/wake", () => false);
        api.on("turn/admit", () => false);
        api.on("loop/start", () => {});
        throw new Error("no network yet");
      },
    },
  ],
});
