import type { ComponentPropsWithoutRef, HTMLAttributes, ReactNode } from 'react';
import { BookOpen, MessageCircle, Sparkles } from '../icons';

export interface MessageProps extends HTMLAttributes<HTMLDivElement> {
  /** `end` = user turn, `start` = assistant turn. */
  align?: 'start' | 'end';
}

/** Layout primitive for one conversation turn. */
export function Message({ align = 'start', className = '', ...props }: MessageProps) {
  return (
    <div
      data-slot="message"
      data-align={align}
      className={`message message--${align} ${className}`.trim()}
      {...props}
    />
  );
}

export type MessageAvatarProps = ComponentPropsWithoutRef<'span'>;

/** Framed (Industrial) or frosted circular (Gloss) turn emblem. */
export function MessageAvatar({ className = '', ...props }: MessageAvatarProps) {
  return (
    <span
      data-slot="message-avatar"
      className={`message__avatar ${className}`.trim()}
      {...props}
    />
  );
}

export type MessageContentProps = ComponentPropsWithoutRef<'div'>;

export function MessageContent({ className = '', ...props }: MessageContentProps) {
  return (
    <div
      data-slot="message-content"
      className={`message__content ${className}`.trim()}
      {...props}
    />
  );
}

export interface BubbleProps extends HTMLAttributes<HTMLDivElement> {
  variant?: 'secondary' | 'ghost' | 'default';
}

export function Bubble({ variant = 'default', className = '', ...props }: BubbleProps) {
  return (
    <div
      data-slot="bubble"
      data-variant={variant}
      className={`bubble bubble--${variant} ${className}`.trim()}
      {...props}
    />
  );
}

export type BubbleContentProps = ComponentPropsWithoutRef<'div'>;

export function BubbleContent({ className = '', ...props }: BubbleContentProps) {
  return (
    <div
      data-slot="bubble-content"
      className={`bubble__content ${className}`.trim()}
      {...props}
    />
  );
}

export interface ChatEmptyProps extends Omit<HTMLAttributes<HTMLDivElement>, 'title'> {
  title: ReactNode;
  description?: ReactNode;
  /** Optional custom emblem stack; Prism's dual icons by default. */
  icon?: ReactNode;
}

/**
 * Empty conversation state: a stacked emblem (Industrial drafting frames /
 * Gloss concentric badges), display title and muted description.
 */
export function ChatEmpty({
  title,
  description,
  icon,
  className = '',
  children,
  ...props
}: ChatEmptyProps) {
  return (
    <div
      data-slot="chat-empty"
      className={`chat-empty ${className}`.trim()}
      {...props}
    >
      <div className="chat-empty__emblem" aria-hidden="true">
        {icon ?? (
          <>
            <span className="chat-empty__emblem-back">
              <BookOpen size={16} />
            </span>
            <span className="chat-empty__emblem-mid">
              <MessageCircle size={16} />
            </span>
            <span className="chat-empty__emblem-front">
              <Sparkles size={16} filled />
            </span>
          </>
        )}
      </div>
      <h3 className="chat-empty__title ui-display">{title}</h3>
      {description ? <p className="chat-empty__description">{description}</p> : null}
      {children}
    </div>
  );
}
