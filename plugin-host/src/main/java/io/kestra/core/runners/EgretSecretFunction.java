package io.kestra.core.runners;

import java.util.Map;

import io.kestra.core.runners.pebble.functions.SecretFunction;
import io.pebbletemplates.pebble.template.EvaluationContext;
import io.pebbletemplates.pebble.template.PebbleTemplate;

/**
 * The host renderer's {@code secret()} function: Kestra's {@link SecretFunction} is not wired here
 * (the host has no secret source), and a render that calls it is refused with a dedicated reason
 * rather than falling through to "Function or Macro [secret] does not exist" (KI-371).
 */
final class EgretSecretFunction extends SecretFunction {
    static final String REASON = "secret(): a plugin host render has no secret source; egret "
        + "resolves secret() in its pre-render (plugin host \u00a73.1)";

    @Override
    public Object execute(Map<String, Object> args, PebbleTemplate template, EvaluationContext context,
                          int lineNumber) {
        throw new EgretSecretRefused(REASON);
    }
}
