import { createContext, useContext } from "react";
import type { StratumApi } from "../api";

export const ApiContext = createContext<StratumApi | null>(null);

export function useApi(): StratumApi {
  const api = useContext(ApiContext);
  if (!api) throw new Error("ApiContext is missing");
  return api;
}
