// Expose a single decision. Consumers never need the device's charge level or its network.
export interface Power {
  lowPower(): boolean
  subscribe(changed: () => void): () => void
}
