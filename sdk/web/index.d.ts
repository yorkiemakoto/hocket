export type TaskState =
  | "admitted"
  | "provisioning"
  | "running"
  | "suspended_llm"
  | "suspended_tool"
  | "completed"
  | "failed"
  | "cancelled";

export type LogStream = "stdout" | "stderr" | "llm";

export interface TaskSpec {
  repo: string;
  base_ref: string;
  commands: string[];
  llm_provider: string;
  llm_wait_ms: number;
  keep_worktree: boolean;
}

export interface LeaseSummary {
  cpu: boolean;
  io: boolean;
  llm_streams: string[];
}

export interface TaskStatus {
  state: TaskState;
  leases: LeaseSummary;
  created_at: string;
  updated_at: string;
  error: string | null;
}

export interface TaskResource {
  id: string;
  spec: TaskSpec;
  status: TaskStatus;
}

export interface CreateTaskResponse {
  id: string;
  state: TaskState;
}

export interface TaskListResponse {
  items: TaskResource[];
  next_cursor: string | null;
}

export interface ProblemDetails {
  type: string;
  title: string;
  status: number;
  detail: string;
  instance?: string;
  code?: string;
}

export class HocketError extends Error {
  constructor(status: number, body: string);
  readonly status: number;
  readonly problem: ProblemDetails | null;
  readonly body: string;
}

export interface RequestOptions {
  signal?: AbortSignal;
}

export interface SubmitTaskOptions extends RequestOptions {
  idempotencyKey?: string;
}

export interface ListTasksOptions extends RequestOptions {
  state?: TaskState;
  limit?: number;
  cursor?: string;
}

export class HocketClient {
  /** Defaults to the page origin. Supply the daemon or proxy base URL without /v1. */
  constructor(baseUrl?: string, options?: { bearerToken?: string });
  submitTask(spec: TaskSpec, options?: SubmitTaskOptions): Promise<CreateTaskResponse>;
  listTasks(options?: ListTasksOptions): Promise<TaskListResponse>;
  getTask(id: string, options?: RequestOptions): Promise<TaskResource>;
  cancelTask(id: string, options?: RequestOptions): Promise<TaskResource>;
  getTaskLog(id: string, stream: LogStream, options?: RequestOptions): Promise<string>;
  /** Yields task snapshots through the first terminal event. Never reconnects. */
  streamTaskEvents(id: string, options?: RequestOptions): AsyncGenerator<TaskResource, void>;
}
