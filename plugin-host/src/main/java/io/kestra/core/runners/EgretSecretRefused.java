package io.kestra.core.runners;

/**
 * {@code secret()} called from a render done inside the plugin host: the host holds no secret
 * source, so the render refuses it with its own host exit code
 * ({@link EgretPluginHost#EXIT_SECRET_IN_RENDER}), not a generic plugin failure (KI-371).
 */
public class EgretSecretRefused extends RuntimeException {
    public EgretSecretRefused(String why) {
        super(why);
    }
}
