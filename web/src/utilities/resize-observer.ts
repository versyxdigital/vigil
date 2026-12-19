import { ref, reactive, onMounted, onBeforeUnmount } from "vue";

export const useResizeObserver = () => {
  // create a new ref,
  // which needs to be attached to an element in a template
  const resizeRef = ref<Element | null>(null);
  const resizeState = reactive({
    dimensions: {
      width: 0,
      height: 0,
    },
  });

  const observer =
    typeof ResizeObserver === "undefined"
      ? null
      : new ResizeObserver((entries) => {
          // called initially and on resize
          entries.forEach((entry) => {
            resizeState.dimensions = entry.contentRect;
          });
        });

  onMounted(() => {
    const element = resizeRef.value;
    if (!element) return;
    // set initial dimensions right before observing: Element.getBoundingClientRect()
    resizeState.dimensions = element.getBoundingClientRect();
    observer?.observe(element);
  });

  onBeforeUnmount(() => {
    observer?.disconnect();
  });

  // return to make them available to whoever consumes this hook
  return { resizeState, resizeRef };
};
