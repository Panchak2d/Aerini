// Without matchMedia the app skips camera easing, so canvas assertions see the final position.
// Tests that exercise motion stub their own.
if (typeof window !== "undefined") delete (window as { matchMedia?: unknown }).matchMedia;
