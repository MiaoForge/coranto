import type {
  DiscussionMessageDto,
  ItemDiscussionResponse,
} from "../../generated";
import {
  asRecord,
  optNumber,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";
import {
  decodeFileLineRef,
  decodeProtocolKind,
} from "./common";

function decodeDiscussionMessage(
  value: unknown,
  label: string,
): DiscussionMessageDto {
  const obj = asRecord(value, label);
  return {
    review_id: optString(obj,"review_id",label),
    diff_hunk: optString(obj,"diff_hunk",label),
    id: reqString(obj, "id", label),
    message_id: optString(obj, "message_id", label),
    parent_id: optString(obj, "parent_id", label),
    depth: reqNumber(obj, "depth", label),
    author_name: reqString(obj, "author_name", label),
    author_address: optString(obj, "author_address", label),
    author_login: optString(obj, "author_login", label),
    subject: optString(obj, "subject", label),
    body: reqString(obj, "body", label),
    sent_at: reqNumber(obj, "sent_at", label),
    revision: optString(obj, "revision", label),
    patch_index: optNumber(obj, "patch_index", label),
    is_reply: reqBoolean(obj, "is_reply", label),
    thread_id: optString(obj, "thread_id", label),
    file_path: optString(obj, "file_path", label),
    diff_side: optString(obj, "diff_side", label),
    start_line: optNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
    is_resolved: reqBoolean(obj, "is_resolved", label),
    is_outdated: reqBoolean(obj, "is_outdated", label),
    file_refs: reqArray(obj.file_refs, `${label}.file_refs`, decodeFileLineRef),
  };
}

export function decodeItemDiscussionResponse(
  value: unknown,
): ItemDiscussionResponse {
  const obj = asRecord(value, "ItemDiscussionResponse");
  return {
    item_id: reqString(obj, "item_id", "ItemDiscussionResponse"),
    protocol: decodeProtocolKind(
      obj.protocol,
      "ItemDiscussionResponse.protocol",
    ),
    messages: reqArray(
      obj.messages,
      "ItemDiscussionResponse.messages",
      decodeDiscussionMessage,
    ),
  };
}
