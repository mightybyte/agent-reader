package com.example.app;

import java.util.List;
import java.util.Map;
import java.io.IOException;

/**
 * The main application class.
 *
 * Holds the entry point and core session management.
 */
@Deprecated
public class Application {
    private static final int MAX_SESSIONS = 10;
    private String name;

    public static void main(String[] args) {
        System.out.println("Hello");
    }

    public void run() {
        var sessions = new ArrayList<>();
    }

    private void close() {
        // cleanup
    }
}

/**
 * A data carrier for session configuration.
 */
public record SessionConfig(String host, int port) {
    public String url() {
        return host + ":" + port;
    }
}

interface SessionManager {
    void open(String id);
    void close(String id);
    boolean isActive(String id);
}

enum SessionState {
    NEW,
    ACTIVE,
    CLOSED
}

@interface Cached {
    int timeout() default 60;
}
