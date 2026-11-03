package com.chino.siglus;

import android.content.Context;
import android.view.Surface;

/**
 * JNI bridge to the Siglus Rust host-driven Android API.
 */
public final class NativeSiglus {
    static {
        System.loadLibrary("siglus");
        System.loadLibrary("siglus_jni");
    }

    private NativeSiglus() {}

    private static boolean sAndroidContextInited = false;

    public static synchronized void initAndroidContext(Context ctx) {
        if (sAndroidContextInited) {
            return;
        }
        if (ctx == null) {
            return;
        }
        nativeInitAndroidContext(ctx.getApplicationContext());
        sAndroidContextInited = true;
    }

    private static native void nativeInitAndroidContext(Context appContext);

    public static native String gameNameFromDir(String gameDirUtf8);
    public static native String gameCoverPathFromDir(String gameDirUtf8);
    public static native String gameCoverMimeFromDir(String gameDirUtf8);

    public static native long create(
            Surface surface,
            int widthPx,
            int heightPx,
            double nativeScaleFactor,
            String gameDirUtf8
    );

    public static native void setNativeMessageboxCallback(long handle);
    public static native void submitMessageboxResult(long handle, long requestId, long value);

    public static native int step(long handle, int dtMs);
    /** Mutes output while the Activity is backgrounded; sound keeps its position. */
    public static native void setAudioPaused(long handle, boolean paused);
    public static native void resize(long handle, int widthPx, int heightPx);
    public static native boolean setSurface(long handle, Surface surface, int widthPx, int heightPx);
    public static native void touch(long handle, int phase, double xPx, double yPx);
    /**
     * Right-button click (down+up delivered at once) at surface pixels. The player
     * no longer uses it: the engine samples input once per pump, so both edges in
     * one pump interval are a single invisible event to it. Kept for callers that
     * really want one atomic click.
     */
    public static native void rightClick(long handle, double xPx, double yPx);
    /**
     * One right-button edge; true is the press, false the release. The two-finger
     * tap sends these from separate pump intervals, like a desktop right click.
     */
    public static native void rightButton(long handle, boolean pressed);
    /** Mouse-wheel notch at the game screen; positive scrolls up. Used by the two-finger swipe gesture. */
    public static native void wheel(long handle, int deltaY);
    /** Forward a raw key code to the engine (0x1B = Escape, the game's cancel/back key). */
    public static native void keyDown(long handle, int keyCode);
    public static native void keyUp(long handle, int keyCode);
    /**
     * Committed IME text (already converted), UTF-8. Sent straight to the
     * focused editbox; ignored when the scene does not want text.
     */
    public static native void textInput(long handle, String text);
    /**
     * IME in-composition (pre-edit) text with its caret range, or null to end
     * or cancel the current composition.
     */
    public static native void imePreedit(long handle, String text, int cursorStart, int cursorEnd);
    /**
     * Caret rect {x, y, w, h} in surface pixels when the scene wants a soft
     * keyboard, or null when no text input is active.
     */
    public static native int[] imeArea(long handle);
    public static native void destroy(long handle);
}
