import { invoke } from '@tauri-apps/api/core';
import type {
  EmbeddingModelStatus,
  RenameTopicTagResponse,
} from '../types';

/** Renames (or merges) a vault-wide @topic tag. */
export const renameTopicTag = (oldTag: string, newTag: string): Promise<RenameTopicTagResponse> =>
  invoke<RenameTopicTagResponse>('rename_topic_tag', { request: { oldTag, newTag } });

export const getEmbeddingModelStatus = (): Promise<EmbeddingModelStatus> =>
  invoke<EmbeddingModelStatus>('get_embedding_model_status');

export const topicService = {
  renameTopicTag,
  getEmbeddingModelStatus,
};
