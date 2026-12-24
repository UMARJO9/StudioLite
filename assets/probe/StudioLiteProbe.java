// Added by StudioLite for its "Screens" tab. It is part of debug builds only: the file lives in
// src/debug, and release builds never see it. Delete it together with its <provider> entry in
// src/debug/AndroidManifest.xml to remove it.
//
// While StudioLite measures, it tells which screen is open, how smoothly it is drawn, which
// Compose functions run again and where on the screen they are. When StudioLite is not
// listening, it only tries to connect to this computer every few seconds. Compose views are
// marked for inspection all the time, as Android Studio's Layout Inspector does: without the
// mark Compose does not keep the names of functions.
package studiolite.probe;

import android.app.Activity;
import android.app.Application;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.view.Choreographer;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;

import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.WeakHashMap;
import java.util.concurrent.LinkedBlockingQueue;

public final class StudioLiteProbe extends ContentProvider
        implements Application.ActivityLifecycleCallbacks, Choreographer.FrameCallback, Runnable {

    /// StudioLite listens here; `adb reverse` brings the port to the device.
    private static final int PORT = 38917;
    private static final int VERSION = 1;
    private static final long TICK_MS = 500;
    private static final long RETRY_MS = 3000;
    private static final long FROZEN_NS = 700000000L;
    /// More names than this in half a second are not worth sending.
    private static final int MAX_NAMES = 400;
    /// Where the functions are is told with every fourth report.
    private static final int OUTLINE_EVERY = 4;
    private static final int MAX_BOXES = 600;
    private static final int MAX_GROUPS = 200000;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final LinkedBlockingQueue<String> outgoing = new LinkedBlockingQueue<String>();
    private final Object lock = new Object();
    /// How many times each Compose function has run since the last report, in order of first runs.
    private LinkedHashMap<String, int[]> composed = new LinkedHashMap<String, int[]>();
    /// Functions of the application itself that have run, as `Name|File.kt`.
    private final Set<String> own = Collections.synchronizedSet(new HashSet<String>());
    /// Compose puts its compositions here once a view is marked with this set.
    private final Set<Object> tables =
            Collections.synchronizedSet(Collections.newSetFromMap(new WeakHashMap<Object, Boolean>()));
    private int tableTag;
    private Class<?> composeView;
    private Ui ui;
    private int reports;
    private volatile boolean measuring;
    private WeakReference<Activity> resumed = new WeakReference<Activity>(null);
    private Object tracer;
    private boolean compose;
    private long lastFrame;
    private long frameNs = 16666667L;
    private int frames;
    private int slow;
    private int frozen;

    @Override
    public boolean onCreate() {
        Context context = getContext();
        if (context == null || !(context.getApplicationContext() instanceof Application)) {
            return false;
        }
        ((Application) context.getApplicationContext()).registerActivityLifecycleCallbacks(this);
        compose = makeTracer();
        try {
            composeView = Class.forName("androidx.compose.ui.platform.AbstractComposeView");
            tableTag = context.getResources().getIdentifier(
                    "inspection_slot_table_set", "id", context.getPackageName());
        } catch (Throwable ignored) {
            // No Compose in this application.
        }
        Thread thread = new Thread(this, "StudioLiteProbe");
        thread.setDaemon(true);
        thread.start();
        return true;
    }

    // --- talking to StudioLite ---------------------------------------------------------------

    @Override
    public void run() {
        while (true) {
            Socket socket = new Socket();
            try {
                socket.connect(new InetSocketAddress("127.0.0.1", PORT), 500);
                socket.setTcpNoDelay(true);
                OutputStream out = socket.getOutputStream();
                outgoing.clear();
                outgoing.add(hello());
                start();
                while (true) {
                    out.write(outgoing.take().getBytes("UTF-8"));
                    out.write('\n');
                    out.flush();
                }
            } catch (Throwable ignored) {
                // Nobody listens, or StudioLite has stopped measuring.
            }
            stop();
            try {
                socket.close();
            } catch (Throwable ignored) {
            }
            try {
                Thread.sleep(RETRY_MS);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    private String hello() {
        Context context = getContext();
        StringBuilder text = new StringBuilder("{\"t\":\"hello\",\"version\":").append(VERSION);
        text.append(",\"package\":");
        quote(text, context == null ? "" : context.getPackageName());
        text.append(",\"pid\":").append(Process.myPid());
        text.append(",\"sdk\":").append(Build.VERSION.SDK_INT);
        text.append(",\"compose\":").append(compose).append('}');
        return text.toString();
    }

    private void start() {
        measuring = true;
        setTracer(tracer);
        main.post(new Runnable() {
            @Override
            public void run() {
                lastFrame = 0;
                Choreographer.getInstance().postFrameCallback(StudioLiteProbe.this);
                main.postDelayed(tick, TICK_MS);
            }
        });
    }

    private void stop() {
        measuring = false;
        setTracer(null);
        main.removeCallbacks(tick);
    }

    private final Runnable tick = new Runnable() {
        @Override
        public void run() {
            if (!measuring) {
                return;
            }
            try {
                outgoing.offer(report());
            } catch (Throwable ignored) {
                // A report that could not be made is left out; the next one may be fine.
            }
            main.postDelayed(this, TICK_MS);
        }
    };

    // --- what is on the screen -----------------------------------------------------------------

    private String report() {
        StringBuilder text = new StringBuilder("{\"t\":\"tick\",\"time\":");
        text.append(System.currentTimeMillis());
        Activity activity = resumed.get();
        text.append(",\"activity\":");
        quote(text, activity == null ? "" : activity.getClass().getName());
        ArrayList<String> fragments = new ArrayList<String>();
        if (activity != null) {
            fragmentsOf(call(activity, "getSupportFragmentManager"), fragments, 0);
        }
        text.append(",\"fragments\":");
        list(text, fragments);
        text.append(",\"windows\":");
        list(text, windows());
        text.append(",\"frames\":").append(frames);
        text.append(",\"slow\":").append(slow);
        text.append(",\"frozen\":").append(frozen);
        text.append(",\"frameMs\":").append(frameNs / 1e6);
        frames = 0;
        slow = 0;
        frozen = 0;
        LinkedHashMap<String, int[]> counted;
        synchronized (lock) {
            counted = composed;
            composed = new LinkedHashMap<String, int[]>();
        }
        if (activity != null && ++reports % OUTLINE_EVERY == 0) {
            try {
                outline(activity, text);
            } catch (Throwable ignored) {
                // Another version of Compose than those this was written for.
            }
        }
        text.append(",\"composed\":[");
        int number = 0;
        for (Map.Entry<String, int[]> entry : counted.entrySet()) {
            if (number == MAX_NAMES) {
                break;
            }
            text.append(number++ == 0 ? "[" : ",[");
            quote(text, entry.getKey());
            text.append(',').append(entry.getValue()[0]).append(']');
        }
        return text.append("]}").toString();
    }

    /// Fragments that are shown now, the outer ones first. Found by their methods, so that an
    /// application without the fragment library still builds.
    private void fragmentsOf(Object manager, ArrayList<String> found, int depth) {
        Object fragments = manager == null ? null : call(manager, "getFragments");
        if (!(fragments instanceof List) || depth > 6) {
            return;
        }
        for (Object fragment : (List<?>) fragments) {
            if (fragment == null || !Boolean.TRUE.equals(call(fragment, "isResumed"))
                    || Boolean.TRUE.equals(call(fragment, "isHidden"))) {
                continue;
            }
            String name = fragment.getClass().getName();
            // Navigation keeps the screens in a fragment of its own, which is not one of them.
            if (!name.startsWith("androidx.navigation.")) {
                found.add(name);
            }
            fragmentsOf(call(fragment, "getChildFragmentManager"), found, depth + 1);
        }
    }

    /// Titles of the windows of the application, the lowest first: dialogs and bottom sheets
    /// are windows of their own.
    private ArrayList<String> windows() {
        ArrayList<String> titles = new ArrayList<String>();
        if (Build.VERSION.SDK_INT < 29) {
            return titles;
        }
        try {
            for (View view : android.view.inspector.WindowInspector.getGlobalWindowViews()) {
                ViewGroup.LayoutParams params = view.getLayoutParams();
                if (view.getVisibility() == View.VISIBLE
                        && params instanceof WindowManager.LayoutParams) {
                    titles.add(String.valueOf(((WindowManager.LayoutParams) params).getTitle()));
                }
            }
        } catch (Throwable ignored) {
        }
        return titles;
    }

    private static Object call(Object target, String name) {
        try {
            Method method = target.getClass().getMethod(name);
            return method.invoke(target);
        } catch (Throwable e) {
            return null;
        }
    }

    // --- frames --------------------------------------------------------------------------------

    @Override
    public void doFrame(long now) {
        if (!measuring) {
            return;
        }
        if (lastFrame != 0) {
            long took = now - lastFrame;
            frames++;
            // A frame and a half means that one was missed.
            if (took > frameNs + frameNs / 2) {
                slow++;
            }
            if (took > FROZEN_NS) {
                frozen++;
            }
        }
        lastFrame = now;
        Choreographer.getInstance().postFrameCallback(this);
    }

    @SuppressWarnings("deprecation")
    private void learnRefreshRate(Activity activity) {
        try {
            float rate = activity.getWindowManager().getDefaultDisplay().getRefreshRate();
            if (rate >= 20 && rate <= 500) {
                frameNs = (long) (1e9 / rate);
            }
        } catch (Throwable ignored) {
        }
    }

    // --- Compose -------------------------------------------------------------------------------

    /// Compose calls its tracer whenever a function runs. It is reached by names, so that an
    /// application without Compose still builds.
    private boolean makeTracer() {
        try {
            Class<?> type = Class.forName("androidx.compose.runtime.CompositionTracer");
            tracer = Proxy.newProxyInstance(type.getClassLoader(), new Class<?>[] {type},
                    new InvocationHandler() {
                        @Override
                        public Object invoke(Object proxy, Method method, Object[] args) {
                            String name = method.getName();
                            if (name.equals("isTraceInProgress")) {
                                return measuring;
                            }
                            if (name.equals("traceEventStart") && args != null && args.length == 4
                                    && args[3] instanceof String) {
                                count((String) args[3]);
                            } else if (name.equals("equals")) {
                                return args != null && proxy == args[0];
                            } else if (name.equals("hashCode")) {
                                return System.identityHashCode(proxy);
                            } else if (name.equals("toString")) {
                                return "StudioLiteProbe";
                            }
                            return null;
                        }
                    });
            return true;
        } catch (Throwable e) {
            return false;
        }
    }

    private void count(String function) {
        String key = ownKey(function);
        if (key != null) {
            own.add(key);
        }
        synchronized (lock) {
            int[] count = composed.get(function);
            if (count == null) {
                composed.put(function, new int[] {1});
            } else {
                count[0]++;
            }
        }
    }

    /// Null takes the tracer away, so that nothing is slowed down while nobody measures.
    private void setTracer(Object value) {
        if (tracer == null) {
            return;
        }
        try {
            Class<?> holder = Class.forName("androidx.compose.runtime.ComposerKt");
            Field field = holder.getDeclaredField("compositionTracer");
            field.setAccessible(true);
            field.set(null, value);
        } catch (Throwable e) {
            // Another version of Compose: the public way in, which cannot take it away again.
            try {
                Class<?> type = Class.forName("androidx.compose.runtime.CompositionTracer");
                Class<?> composer = Class.forName("androidx.compose.runtime.Composer");
                Object companion = composer.getField("Companion").get(null);
                if (value != null) {
                    companion.getClass().getMethod("setTracer", type).invoke(companion, value);
                }
            } catch (Throwable ignored) {
            }
        }
    }

    /// `CartItem|CartItem.kt` of `com.shop.cart.CartItem (CartItem.kt:22)`, or null for a function
    /// of a library.
    static String ownKey(String function) {
        int open = function.indexOf(" (");
        String full = open < 0 ? function : function.substring(0, open);
        for (String library : LIBRARIES) {
            if (full.startsWith(library)) {
                return null;
            }
        }
        String file = open < 0 ? "" : function.substring(open + 2);
        int colon = file.lastIndexOf(':');
        return full.substring(full.lastIndexOf('.') + 1) + "|" + (colon < 0 ? file : file.substring(0, colon));
    }

    private static final String[] LIBRARIES =
            {"androidx.", "android.", "kotlin.", "kotlinx.", "com.google."};

    /// `CartItem|CartItem.kt` of what Compose keeps about a function: `C(CartItem)P(1)…:CartItem.kt#x`.
    /// Null for anything that is not the body of a function.
    static String sourceKey(String info) {
        if (info == null || !info.startsWith("C(")) {
            return null;
        }
        int close = info.indexOf(')');
        int colon = info.lastIndexOf(':');
        if (close < 3 || colon < close) {
            return null;
        }
        int hash = info.indexOf('#', colon);
        return info.substring(2, close) + "|" + info.substring(colon + 1, hash < 0 ? info.length() : hash);
    }

    /// Tells where a node of the interface is on the screen, or null if it is not shown.
    interface Measure {
        float[] bounds(Object node);
    }

    /// The parts of Compose that are reached by names.
    static final class Tree {
        final Method groups;
        final Method info;
        final Method node;
        int visited;

        Tree() throws Exception {
            Class<?> data = Class.forName("androidx.compose.runtime.tooling.CompositionData");
            Class<?> group = Class.forName("androidx.compose.runtime.tooling.CompositionGroup");
            groups = data.getMethod("getCompositionGroups");
            info = group.getMethod("getSourceInfo");
            node = group.getMethod("getNode");
        }

        /// Goes through the groups below `data` and adds the places of the functions named in
        /// `own` to `found`, as a name and four numbers. Returns the place of everything below.
        float[] walk(Object data, Measure measure, Set<String> own, List<Object[]> found)
                throws Exception {
            float[] all = null;
            for (Object group : (Iterable<?>) groups.invoke(data)) {
                if (++visited > MAX_GROUPS) {
                    break;
                }
                Object shown = node.invoke(group);
                float[] box = shown == null ? null : measure.bounds(shown);
                box = union(box, walk(group, measure, own, found));
                String key = sourceKey((String) info.invoke(group));
                if (key != null && box != null && own.contains(key) && found.size() < MAX_BOXES) {
                    found.add(new Object[] {key, box});
                }
                all = union(all, box);
            }
            return all;
        }
    }

    static float[] union(float[] a, float[] b) {
        if (a == null || b == null) {
            return a == null ? b : a;
        }
        return new float[] {
            Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])
        };
    }

    /// Measures nodes of Compose's interface on the screen of the device.
    private static final class Ui implements Measure {
        final Class<?> layoutInfo = Class.forName("androidx.compose.ui.layout.LayoutInfo");
        final Class<?> owner = Class.forName("androidx.compose.ui.platform.AndroidComposeView");
        final Method coordinates = layoutInfo.getMethod("getCoordinates");
        final Method attached = layoutInfo.getMethod("isAttached");
        final Method placed = layoutInfo.getMethod("isPlaced");
        final Method parent = layoutInfo.getMethod("getParentInfo");
        final Method root = owner.getMethod("getRoot");
        final Method inWindow;
        final Method[] sides = new Method[4];
        /// Where the windows of Compose's roots begin on the screen.
        final IdentityHashMap<Object, int[]> windows = new IdentityHashMap<Object, int[]>();

        Ui() throws Exception {
            Class<?> layout = Class.forName("androidx.compose.ui.layout.LayoutCoordinates");
            Class<?> helpers = Class.forName("androidx.compose.ui.layout.LayoutCoordinatesKt");
            inWindow = helpers.getMethod("boundsInWindow", layout);
            Class<?> rect = Class.forName("androidx.compose.ui.geometry.Rect");
            String[] names = {"getLeft", "getTop", "getRight", "getBottom"};
            for (int i = 0; i < 4; i++) {
                sides[i] = rect.getMethod(names[i]);
            }
        }

        void find(View view, int depth) throws Exception {
            if (owner.isInstance(view)) {
                int[] screen = new int[2];
                int[] window = new int[2];
                view.getLocationOnScreen(screen);
                view.getLocationInWindow(window);
                windows.put(root.invoke(view), new int[] {screen[0] - window[0], screen[1] - window[1]});
            } else if (view instanceof ViewGroup && depth < 60) {
                ViewGroup group = (ViewGroup) view;
                for (int i = 0; i < group.getChildCount(); i++) {
                    find(group.getChildAt(i), depth + 1);
                }
            }
        }

        @Override
        public float[] bounds(Object node) {
            try {
                if (!layoutInfo.isInstance(node) || !Boolean.TRUE.equals(attached.invoke(node))
                        || !Boolean.TRUE.equals(placed.invoke(node))) {
                    return null;
                }
                Object top = node;
                for (Object up = node; up != null; up = parent.invoke(up)) {
                    top = up;
                }
                int[] window = windows.get(top);
                Object rect = inWindow.invoke(null, coordinates.invoke(node));
                float[] box = new float[4];
                for (int i = 0; i < 4; i++) {
                    box[i] = (Float) sides[i].invoke(rect) + (window == null ? 0 : window[i % 2]);
                }
                // What is scrolled away or covered has no size.
                return box[2] - box[0] < 1 || box[3] - box[1] < 1 ? null : box;
            } catch (Throwable e) {
                return null;
            }
        }
    }

    /// Where the application's own functions are on the screen right now.
    @SuppressWarnings("deprecation")
    private void outline(Activity activity, StringBuilder text) throws Exception {
        if (tableTag == 0 || tables.isEmpty() || own.isEmpty() || Build.VERSION.SDK_INT < 29) {
            return;
        }
        if (ui == null) {
            ui = new Ui();
        }
        ui.windows.clear();
        for (View view : android.view.inspector.WindowInspector.getGlobalWindowViews()) {
            ui.find(view, 0);
        }
        android.graphics.Point size = new android.graphics.Point();
        activity.getWindowManager().getDefaultDisplay().getRealSize(size);
        ArrayList<Object[]> found = new ArrayList<Object[]>();
        Tree tree = new Tree();
        Object[] known;
        synchronized (tables) {
            known = tables.toArray();
        }
        for (Object table : known) {
            tree.walk(table, ui, own, found);
        }
        text.append(",\"screen\":[").append(size.x).append(',').append(size.y).append("],\"boxes\":[");
        for (int i = 0; i < found.size(); i++) {
            String[] key = ((String) found.get(i)[0]).split("\\|", 2);
            float[] box = (float[]) found.get(i)[1];
            text.append(i == 0 ? "[" : ",[");
            quote(text, key[0]);
            text.append(',');
            quote(text, key.length > 1 ? key[1] : "");
            for (float side : box) {
                text.append(',').append(Math.round(side));
            }
            text.append(']');
        }
        text.append(']');
    }

    /// Marks the Compose views of an activity before they are first drawn, so that Compose
    /// keeps the names of the functions and lists its compositions.
    private void mark(View view, int depth) {
        if (composeView.isInstance(view)) {
            if (view.getTag(tableTag) == null) {
                view.setTag(tableTag, tables);
            }
        } else if (view instanceof ViewGroup && depth < 60) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) {
                mark(group.getChildAt(i), depth + 1);
            }
        }
    }

    private void mark(Activity activity) {
        try {
            View decor = activity.getWindow().peekDecorView();
            if (decor != null && composeView != null && tableTag != 0) {
                mark(decor, 0);
            }
        } catch (Throwable ignored) {
        }
    }

    // --- JSON ----------------------------------------------------------------------------------

    private static void list(StringBuilder text, List<String> items) {
        text.append('[');
        for (int i = 0; i < items.size(); i++) {
            if (i > 0) {
                text.append(',');
            }
            quote(text, items.get(i));
        }
        text.append(']');
    }

    private static void quote(StringBuilder text, String value) {
        text.append('"');
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            if (c == '"' || c == '\\') {
                text.append('\\').append(c);
            } else if (c < 0x20) {
                text.append(String.format("\\u%04x", (int) c));
            } else {
                text.append(c);
            }
        }
        text.append('"');
    }

    // --- the activity in front -----------------------------------------------------------------

    @Override
    public void onActivityResumed(Activity activity) {
        // The views are there by now and are not drawn yet.
        mark(activity);
        resumed = new WeakReference<Activity>(activity);
        learnRefreshRate(activity);
    }

    @Override
    public void onActivityPaused(Activity activity) {
        if (resumed.get() == activity) {
            resumed = new WeakReference<Activity>(null);
        }
    }

    @Override
    public void onActivityCreated(Activity activity, Bundle state) {
    }

    @Override
    public void onActivityStarted(Activity activity) {
        mark(activity);
    }

    @Override
    public void onActivityStopped(Activity activity) {
    }

    @Override
    public void onActivitySaveInstanceState(Activity activity, Bundle state) {
    }

    @Override
    public void onActivityDestroyed(Activity activity) {
    }

    // --- a provider only to be started with the application -----------------------------------

    @Override
    public Cursor query(Uri uri, String[] columns, String where, String[] args, String order) {
        return null;
    }

    @Override
    public String getType(Uri uri) {
        return null;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        return null;
    }

    @Override
    public int delete(Uri uri, String where, String[] args) {
        return 0;
    }

    @Override
    public int update(Uri uri, ContentValues values, String where, String[] args) {
        return 0;
    }
}
