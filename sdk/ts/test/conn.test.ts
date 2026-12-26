import { memPair } from "../src/wire/conn"
import { connContract } from "./support/conn_contract"

// memPair is the SDK's fake transport: it passes the same contract the
// ws and pipe transports run.
connContract("mem", memPair)
