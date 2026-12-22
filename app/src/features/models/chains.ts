import type { Chain, ModelRef } from "../../ipc/bindings";

/** Provider id of a chain picked as a chat's model; the model id is the chain's name. */
export const CHAIN_PROVIDER = "chain";
/** The built-in chain, made of free models from the providers that are set up. */
export const FREE_DEFAULT = "free-default";

export const chainRef = (c: Chain): ModelRef => ({ providerId: CHAIN_PROVIDER, modelId: c.name });
export const isChain = (m: ModelRef | null | undefined): boolean => m?.providerId === CHAIN_PROVIDER;
