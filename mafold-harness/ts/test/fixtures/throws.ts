import { harness } from "@mafold/harness"
export default harness({ loop: async () => { throw new Error("no fuel here") } })
