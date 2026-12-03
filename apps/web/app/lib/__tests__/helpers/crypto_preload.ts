import { ready } from '../../crypto/load'
import { cryptoWasm } from './crypto'

// Hashes, signatures and key exchanges go through the crypto module, so every test file starts
// with it loaded.
await ready(cryptoWasm)
