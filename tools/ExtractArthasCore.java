import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

/**
 * Releases the bundled Arthas core JAR into the plugin's private runtime directory.
 *
 * Why this tiny helper exists: the host's fs.write-bytes API caps a single write at
 * 16 MiB, while the official Arthas 4.3.6 arthas-core.jar is 16.51 MiB. The Rust plugin
 * writes two ~8 MiB slices with fs.write-bytes (both inside fs.plugin-dir()) and runs
 * this class with the already-declared `process:java` capability.
 *
 * It only touches the paths passed by the plugin (all under fs.plugin-dir()) and never
 * accesses the network. The resulting arthas-core.jar is accepted only when its
 * SHA-256 equals the pinned digest of the official Arthas 4.3.6 distribution JAR;
 * an already cached file is also verified by SHA-256 before being reused.
 *
 * Build (reproducible bytecode, Java 8 compatible):
 *   javac -Xlint:-options --release 8 -encoding UTF-8 -d tools/build tools/ExtractArthasCore.java
 *   cp tools/build/ExtractArthasCore.class assets/ExtractArthasCore.class
 */
public final class ExtractArthasCore {
    private static final int BUFFER_SIZE = 256 * 1024;

    private ExtractArthasCore() {}

    public static void main(String[] args) throws Exception {
        if (args.length != 4) {
            System.err.println("usage: ExtractArthasCore <runtimeDir> <part1> <part2> <expectedSha256>");
            System.exit(1);
            return;
        }
        Path runtimeDir = Paths.get(args[0]);
        Path part1 = Paths.get(args[1]);
        Path part2 = Paths.get(args[2]);
        String expected = args[3].toLowerCase(java.util.Locale.ROOT);
        Path core = runtimeDir.resolve("arthas-core.jar");

        try {
            Files.createDirectories(runtimeDir);
            if (Files.isRegularFile(core) && expected.equals(sha256OfFile(core))) {
                deleteQuietly(part1);
                deleteQuietly(part2);
                System.out.println("cached arthas-core.jar sha256 verified");
                return;
            }
            if (!Files.isRegularFile(part1) || !Files.isRegularFile(part2)) {
                throw new IOException("bundled core slices missing and cache is not valid");
            }

            Path temp = Files.createTempFile(runtimeDir, ".arthas-core-", ".tmp");
            try {
                MessageDigest digest = newDigest();
                byte[] buffer = new byte[BUFFER_SIZE];
                try (OutputStream out = Files.newOutputStream(temp, StandardOpenOption.WRITE,
                        StandardOpenOption.TRUNCATE_EXISTING)) {
                    for (Path part : new Path[] { part1, part2 }) {
                        try (InputStream in = Files.newInputStream(part)) {
                            int n;
                            while ((n = in.read(buffer)) != -1) {
                                out.write(buffer, 0, n);
                                digest.update(buffer, 0, n);
                            }
                        }
                    }
                }
                String actual = toHex(digest.digest());
                if (!expected.equals(actual)) {
                    throw new IOException("SHA-256 mismatch for extracted arthas-core.jar: " + actual);
                }
                moveReplace(temp, core);
            } finally {
                deleteQuietly(temp);
            }
            deleteQuietly(part1);
            deleteQuietly(part2);
            System.out.println("extracted arthas-core.jar sha256 verified");
        } catch (Throwable t) {
            System.err.println("extract arthas-core.jar failed: " + t);
            System.exit(4);
        }
    }

    private static String sha256OfFile(Path file) throws IOException, NoSuchAlgorithmException {
        MessageDigest digest = newDigest();
        byte[] buffer = new byte[BUFFER_SIZE];
        try (InputStream in = Files.newInputStream(file)) {
            int n;
            while ((n = in.read(buffer)) != -1) {
                digest.update(buffer, 0, n);
            }
        }
        return toHex(digest.digest());
    }

    private static MessageDigest newDigest() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 unavailable", e);
        }
    }

    private static String toHex(byte[] bytes) {
        StringBuilder sb = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) {
            sb.append(Character.forDigit((b >> 4) & 0xf, 16));
            sb.append(Character.forDigit(b & 0xf, 16));
        }
        return sb.toString();
    }

    private static void moveReplace(Path from, Path to) throws IOException {
        try {
            Files.move(from, to, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (AtomicMoveNotSupportedException | UnsupportedOperationException e) {
            Files.move(from, to, StandardCopyOption.REPLACE_EXISTING);
        }
    }

    private static void deleteQuietly(Path path) {
        try {
            Files.deleteIfExists(path);
        } catch (IOException ignored) {
            // Best effort cleanup of temporary slices inside plugin_dir().
        }
    }
}
