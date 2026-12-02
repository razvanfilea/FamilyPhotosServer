-- Deleting a photo or a user now also deletes the favorites that point to it
create table favorite_photos_new
(
    user_id  text    not null,
    photo_id integer not null,
    primary key (user_id, photo_id),
    foreign key (user_id) references users (id) on delete cascade,
    foreign key (photo_id) references photos (id) on delete cascade
);

insert into favorite_photos_new (user_id, photo_id)
select user_id, photo_id from favorite_photos;

drop table favorite_photos;

alter table favorite_photos_new rename to favorite_photos;
