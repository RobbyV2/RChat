import { ready } from '../../p2p/core_load'
import { p2pWasm } from './p2p_core'

// Keys, records and chains go through the P2P module, so every test file starts with it loaded.
await ready(p2pWasm)
