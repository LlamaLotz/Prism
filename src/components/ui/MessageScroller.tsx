import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ComponentProps,
  type ComponentPropsWithoutRef,
  type CSSProperties,
  type ReactElement,
  type RefObject,
} from 'react';
import {
  MessageScroller as MessageScrollerPrimitive,
  useMessageScroller,
  useMessageScrollerScrollable,
  useMessageScrollerVisibility,
} from '@shadcn/react/message-scroller';
import { ArrowDown } from '../icons';
import { duration, easeOut, prefersReducedMotion, useSizeMorph } from '../../lib/motion';
import './message-scroller.css';

export { useMessageScroller, useMessageScrollerScrollable, useMessageScrollerVisibility };

interface MessageScrollerRuntime {
  contentRef: RefObject<HTMLDivElement | null>;
}

const MessageScrollerRuntimeContext = createContext<MessageScrollerRuntime | null>(null);

export type MessageScrollerProviderProps = ComponentProps<
  typeof MessageScrollerPrimitive.Provider
>;

/**
 * HextaUI / shadcn `MessageScroller` provider, wired with Prism's defaults:
 * follow the latest turn, remember user turns with a trailing anchor, and keep
 * a 64px peek of the previous item when a new turn is anchored.
 */
export function MessageScrollerProvider({
  autoScroll = true,
  defaultScrollPosition = 'last-anchor',
  scrollPreviousItemPeek = 64,
  children,
  ...props
}: MessageScrollerProviderProps) {
  const contentRef = useRef<HTMLDivElement | null>(null);
  const runtime = useMemo<MessageScrollerRuntime>(() => ({ contentRef }), []);
  return (
    <MessageScrollerRuntimeContext.Provider value={runtime}>
      <MessageScrollerPrimitive.Provider
        autoScroll={autoScroll}
        defaultScrollPosition={defaultScrollPosition}
        scrollPreviousItemPeek={scrollPreviousItemPeek}
        {...props}
      >
        {children}
      </MessageScrollerPrimitive.Provider>
    </MessageScrollerRuntimeContext.Provider>
  );
}

export type MessageScrollerRootProps = ComponentProps<typeof MessageScrollerPrimitive.Root>;

export function MessageScroller({ className = '', ...props }: MessageScrollerRootProps) {
  return (
    <MessageScrollerPrimitive.Root
      data-slot="message-scroller"
      className={`message-scroller ${className}`.trim()}
      {...props}
    />
  );
}

export type MessageScrollerViewportProps = ComponentProps<
  typeof MessageScrollerPrimitive.Viewport
>;

/**
 * Scrollable region. The primitive owns scroll state and keyboard intent;
 * Prism adds `data-slot`, themed edge fade masks and a scrollable/focus ring.
 */
export function MessageScrollerViewport({
  className = '',
  onWheel,
  onScroll,
  onPointerDown,
  ...props
}: MessageScrollerViewportProps) {
  const lastScrollTopRef = useRef(0);
  const syntheticIntentRef = useRef(false);

  // Native scrollbar drags and programmatic scrolls bypass the primitive's
  // wheel/touch/key intent listeners. Feed a synthetic wheel through its
  // onWheel handler when the reader scrolls up during autoscroll so the mode
  // leaves "following-bottom" instead of masking the jump button.
  const emitUserScrollIntent = useCallback((el: HTMLDivElement) => {
    if (syntheticIntentRef.current) return;
    syntheticIntentRef.current = true;
    try {
      el.dispatchEvent(
        new WheelEvent('wheel', { deltaY: -1, bubbles: true, cancelable: false }),
      );
    } finally {
      syntheticIntentRef.current = false;
    }
  }, []);

  const handleWheel: NonNullable<MessageScrollerViewportProps['onWheel']> = (event) => {
    if (syntheticIntentRef.current) return;
    onWheel?.(event);
  };

  const handlePointerDown: NonNullable<MessageScrollerViewportProps['onPointerDown']> = (event) => {
    onPointerDown?.(event);
    const el = event.currentTarget;
    if (event.target !== el) return;
    const native = event.nativeEvent;
    if (native.offsetX >= el.clientWidth || native.offsetY >= el.clientHeight) {
      emitUserScrollIntent(el);
    }
  };

  const handleScroll: NonNullable<MessageScrollerViewportProps['onScroll']> = (event) => {
    onScroll?.(event);
    const el = event.currentTarget;
    const top = el.scrollTop;
    const previous = lastScrollTopRef.current;
    if (
      el.hasAttribute('data-autoscrolling') &&
      top < previous - 1 &&
      el.scrollHeight - top - el.clientHeight > 12
    ) {
      emitUserScrollIntent(el);
      requestAnimationFrame(() => {
        el.dispatchEvent(new Event('scroll'));
      });
    }
    lastScrollTopRef.current = top;
  };

  return (
    <MessageScrollerPrimitive.Viewport
      data-slot="message-scroller-viewport"
      className={`message-scroller__viewport ${className}`.trim()}
      onWheel={handleWheel}
      onScroll={handleScroll}
      onPointerDown={handlePointerDown}
      {...props}
    />
  );
}

/**
 * Holds the trailing spacer's previous height for two frames when the
 * primitive collapses it, so streamed content cannot visibly snap while the
 * spacer's height drops to zero.
 */
function useSpacerHold(contentRef: RefObject<HTMLDivElement | null>) {
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (!content) return;
    let lastHeight = 0;
    let releaseFrame = 0;
    const read = () => {
      const spacer = content.querySelector<HTMLElement>('[data-message-scroller-spacer]');
      if (!spacer) return;
      const height = spacer.hidden ? 0 : spacer.getBoundingClientRect().height;
      if (lastHeight > 0 && height === 0) {
        const hold = Math.ceil(lastHeight);
        content.style.setProperty('--scroller-spacer-hold', `${hold}px`);
        content.dataset.spacerHold = 'true';
        window.cancelAnimationFrame(releaseFrame);
        releaseFrame = window.requestAnimationFrame(() => {
          releaseFrame = window.requestAnimationFrame(() => {
            content.style.removeProperty('--scroller-spacer-hold');
            delete content.dataset.spacerHold;
          });
        });
      }
      if (height > 0) lastHeight = height;
    };
    const mutations =
      typeof MutationObserver !== 'undefined' ? new MutationObserver(read) : null;
    mutations?.observe(content, {
      attributes: true,
      attributeFilter: ['hidden', 'style'],
      childList: true,
      subtree: true,
    });
    const resize = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(read) : null;
    const spacer = content.querySelector<HTMLElement>('[data-message-scroller-spacer]');
    if (spacer) resize?.observe(spacer);
    read();
    return () => {
      window.cancelAnimationFrame(releaseFrame);
      mutations?.disconnect();
      resize?.disconnect();
      content.style.removeProperty('--scroller-spacer-hold');
      delete content.dataset.spacerHold;
    };
  }, [contentRef]);
}

export interface MessageScrollerContentProps
  extends ComponentProps<typeof MessageScrollerPrimitive.Content> {
  /** True while a response is streaming; reflected on `aria-busy`. */
  streaming?: boolean;
}

export function MessageScrollerContent({
  streaming = false,
  className = '',
  ...props
}: MessageScrollerContentProps) {
  const runtime = useContext(MessageScrollerRuntimeContext);
  const localRef = useRef<HTMLDivElement | null>(null);
  useSpacerHold(localRef);
  const attachRef = useCallback(
    (node: HTMLDivElement | null) => {
      localRef.current = node;
      if (runtime) runtime.contentRef.current = node;
    },
    [runtime],
  );
  return (
    <MessageScrollerPrimitive.Content
      ref={attachRef}
      data-slot="message-scroller-content"
      aria-busy={streaming}
      className={`message-scroller__content ${className}`.trim()}
      {...props}
    />
  );
}

export interface MessageScrollerItemProps
  extends ComponentProps<typeof MessageScrollerPrimitive.Item> {
  /** Subtle entrance motion for newly streamed or submitted turns. */
  animated?: boolean;
}

export function MessageScrollerItem({
  animated = false,
  className = '',
  ...props
}: MessageScrollerItemProps) {
  return (
    <MessageScrollerPrimitive.Item
      data-slot="message-scroller-item"
      data-animated={animated ? 'true' : undefined}
      className={`message-scroller__item ${className}`.trim()}
      {...props}
    />
  );
}

/**
 * Counts new messages that arrive while the reader is scrolled away from the
 * live edge. The initial transcript is seeded as already seen, and returning
 * to the bottom (or jumping) clears the counter.
 */
export function useUnseenCount(): { count: number; reset: () => void } {
  const runtime = useContext(MessageScrollerRuntimeContext);
  const contentRef = runtime?.contentRef;
  const scrollable = useMessageScrollerScrollable();
  const [count, setCount] = useState(0);
  const countRef = useRef(0);
  const seenRef = useRef<Set<string>>(new Set());
  const seededRef = useRef(false);
  const awayRef = useRef(scrollable.end);
  awayRef.current = scrollable.end;

  const reset = useCallback(() => {
    if (countRef.current === 0) return;
    countRef.current = 0;
    setCount(0);
  }, []);

  const readIds = useCallback(() => {
    const content = contentRef?.current;
    if (!content) return [] as string[];
    const ids: string[] = [];
    content.querySelectorAll<HTMLElement>('[data-message-id]').forEach((element) => {
      const id = element.dataset.messageId;
      if (id) ids.push(id);
    });
    return ids;
  }, [contentRef]);

  useLayoutEffect(() => {
    const content = contentRef?.current;
    if (!content) return;
    if (!seededRef.current) {
      seenRef.current = new Set(readIds());
      seededRef.current = true;
    }
    const sync = () => {
      let added = 0;
      const ids = readIds();
      // Older messages loaded above the ones already seen are not new.
      const oldest = ids.findIndex((id) => seenRef.current.has(id));
      ids.forEach((id, index) => {
        if (seenRef.current.has(id)) return;
        seenRef.current.add(id);
        if (index > oldest) added += 1;
      });
      if (added > 0 && awayRef.current) {
        countRef.current += added;
        setCount(countRef.current);
      }
    };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(content, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [contentRef, readIds]);

  useEffect(() => {
    if (scrollable.end) return;
    reset();
    for (const id of readIds()) seenRef.current.add(id);
  }, [scrollable.end, reset, readIds]);

  return { count, reset };
}

export type MessageScrollerButtonProps = Omit<
  ComponentProps<typeof MessageScrollerPrimitive.Button>,
  'render' | 'children' | 'direction'
> & {
  /** Accessible label used while no unseen messages are waiting. */
  label?: string;
};

/**
 * Floating jump-to-latest control. Inactive when the reader is at the live
 * edge (primitive `data-active="false"`, `inert` + out of tab order), then
 * morphs from a compact arrow to an "N new message(s)" pill as unseen turns
 * arrive while scrolled up.
 */
export function MessageScrollerButton({
  className = '',
  behavior = 'smooth',
  label = 'Jump to latest messages',
  onClick,
  ...props
}: MessageScrollerButtonProps) {
  const { count, reset } = useUnseenCount();
  const size = useSizeMorph<HTMLSpanElement>(count, { duration: duration.standard });
  const text = count === 1 ? '1 new message' : count > 1 ? `${count} new messages` : '';

  const renderButton = (
    renderProps: Record<string, unknown>,
    state: { active: boolean },
  ): ReactElement => {
    const {
      children: _primitiveChildren,
      onClick: primitiveClick,
      style: primitiveStyle,
      ...rest
    } = renderProps as ComponentPropsWithoutRef<'button'> & Record<string, unknown>;
    return (
      <button
        {...(rest as ComponentPropsWithoutRef<'button'>)}
        type="button"
        data-slot="message-scroller-button"
        data-active={state.active ? 'true' : 'false'}
        data-unseen={count > 0 ? String(count) : undefined}
        aria-label={count > 0 ? text : label}
        className={`message-scroller__button ${className}`.trim()}
        style={{ ...(primitiveStyle as CSSProperties | undefined), ...(size.style ?? {}) }}
        onClick={(event) => {
          onClick?.(event);
          (primitiveClick as React.MouseEventHandler<HTMLButtonElement> | undefined)?.(event);
          if (!event.defaultPrevented) reset();
        }}
      >
        <span className="message-scroller__button-sizer" aria-hidden="true">
          <ArrowDown size={15} aria-hidden="true" />
          {text ? <span>{text}</span> : null}
        </span>
        <span
          className="message-scroller__button-content"
          data-morphing={size.morphing ? 'true' : undefined}
        >
          <ArrowDown size={15} aria-hidden="true" />
          {text ? <span className="message-scroller__button-label">{text}</span> : null}
        </span>
      </button>
    );
  };

  return (
    <MessageScrollerPrimitive.Button
      direction="end"
      behavior={behavior}
      render={renderButton}
      {...props}
    />
  );
}

/** Re-export the timing constants the scroller uses for callers that compose it. */
export const messageScrollerMotion = { duration, easeOut, prefersReducedMotion } as const;
