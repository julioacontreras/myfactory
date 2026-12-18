// A project's steps: initial history and live progress over SSE.
// EventSource reconnects on its own and sends Last-Event-ID, so no steps are lost.
import { useCallback, useEffect, useState } from "react";

import { api, type Step } from "../api/client";
import { mergeSteps } from "../lib/format";

export function useSteps(projectId: string) {
  const [steps, setSteps] = useState<Step[]>([]);
  const [nextBefore, setNextBefore] = useState<number | null>(null);
  const [live, setLive] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setSteps([]);
    api
      .listSteps(projectId)
      .then((page) => {
        if (cancelled) return;
        setSteps((cur) => mergeSteps(cur, page.steps));
        setNextBefore(page.next_before_id ?? null);
      })
      .catch((e: Error) => !cancelled && setError(e.message));

    const source = new EventSource(api.eventsUrl(projectId));
    source.addEventListener("open", () => setLive(true));
    source.addEventListener("error", () => setLive(false));
    source.addEventListener("step", (e) => {
      const step = JSON.parse((e as MessageEvent).data) as Step;
      setSteps((cur) => mergeSteps(cur, [step]));
    });
    return () => {
      cancelled = true;
      source.close();
    };
  }, [projectId]);

  const loadMore = useCallback(async () => {
    if (!nextBefore) return;
    const page = await api.listSteps(projectId, nextBefore);
    setSteps((cur) => mergeSteps(cur, page.steps));
    setNextBefore(page.next_before_id ?? null);
  }, [projectId, nextBefore]);

  return { steps, live, error, hasMore: nextBefore !== null, loadMore };
}
